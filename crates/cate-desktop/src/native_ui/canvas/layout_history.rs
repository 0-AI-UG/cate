use super::WorkspaceCanvas;
use crate::native_ui::worker::Request;
use cate_client::LayoutHistoryDirection::{self, Redo, Undo};
use gpui_kit::{Context, KeyDownEvent, Keystroke, Window};

impl WorkspaceCanvas {
    fn can_use_layout_history(&self, direction: LayoutHistoryDirection) -> bool {
        !self.relation_editor_holds_history()
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.allows(direction))
    }

    pub(super) fn use_layout_history(
        &mut self,
        direction: LayoutHistoryDirection,
        cx: &mut Context<Self>,
    ) {
        if !self.can_use_layout_history(direction) {
            return;
        }
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::LayoutHistory {
                folder: self.folder.clone(),
                epoch,
                direction,
            })
            .is_err();
        cx.notify();
    }

    pub(super) fn layout_history_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus.is_focused(window)
            || self.terminal_focus.is_some()
            || self.relation_editor_holds_history()
        {
            return false;
        }
        let Some(direction) = history_direction(&event.keystroke) else {
            return false;
        };
        cx.stop_propagation();
        if !event.is_held {
            self.use_layout_history(direction, cx);
        }
        true
    }
}

fn history_direction(keystroke: &Keystroke) -> Option<LayoutHistoryDirection> {
    let modifiers = keystroke.modifiers;
    (keystroke.key == "z"
        && modifiers.platform
        && !modifiers.control
        && !modifiers.alt
        && !modifiers.function)
        .then_some(if modifiers.shift { Redo } else { Undo })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_requires_the_platform_modifier_and_uses_shift_for_redo() {
        let direction = |key| history_direction(&Keystroke::parse(key).unwrap());
        assert_eq!(direction("cmd-z"), Some(Undo));
        assert_eq!(direction("cmd-shift-z"), Some(Redo));
        for key in ["z", "ctrl-z", "cmd-alt-z", "cmd-ctrl-z", "cmd-y"] {
            assert_eq!(direction(key), None, "{key}");
        }
    }
}
