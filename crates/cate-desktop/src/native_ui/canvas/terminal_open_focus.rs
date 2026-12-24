//! A terminal the user just opened takes the keyboard once the layout shows
//! it, like legacy, where a created panel becomes the focused panel.

use super::WorkspaceCanvas;
use cate_model::{Document, NodeId, PanelId, PanelKind, Placement};
use gpui_kit::{Context, Window};

/// What a pending open focus does with the current document.
#[derive(Debug, PartialEq, Eq)]
enum Opened {
    /// The layout edit has not landed yet.
    Wait,
    /// The terminal shows its screen, on `node` when it lives on a canvas.
    Focus(Option<NodeId>),
    /// The panel is gone or became something else.
    Drop,
}

/// `screen`: the terminal draws a screen. Focus on a terminal without one is
/// dropped as the terminals update.
fn opened(document: &Document, panel: &PanelId, screen: bool) -> Opened {
    match document.panels.get(panel).map(|record| record.kind) {
        // A created panel is not in the document until its edit lands.
        None => Opened::Wait,
        // A picked surface becomes the terminal in place.
        Some(PanelKind::Surface) => Opened::Wait,
        Some(PanelKind::Terminal) if !screen => Opened::Wait,
        Some(PanelKind::Terminal) => {
            let node = match document
                .placements()
                .ok()
                .and_then(|mut all| all.remove(panel))
            {
                Some(Placement::Canvas { node, .. }) => Some(node),
                _ => None,
            };
            Opened::Focus(node)
        }
        Some(_) => Opened::Drop,
    }
}

impl WorkspaceCanvas {
    /// Focuses the created `panel` once it shows: a terminal's screen, or the
    /// address of a Browser on its start page.
    pub(super) fn focus_when_opened(&mut self, kind: PanelKind, panel: &PanelId) {
        let opened = |wanted| (kind == wanted).then(|| panel.clone());
        self.terminal_open_focus = opened(PanelKind::Terminal);
        self.browser_chrome.open_focus = opened(PanelKind::Browser);
    }

    /// A press on the tab of `panel` gives a terminal the keyboard, also when
    /// it had it before, as in Electron.
    pub(super) fn return_to_terminal(&mut self, panel: &PanelId) {
        let terminal = |record: &cate_model::Panel| record.kind == PanelKind::Terminal;
        let pressed = self.document.panels.get(panel).is_some_and(terminal);
        self.terminal_open_focus = pressed.then(|| panel.clone());
    }

    /// A title edited in the sidebar keeps the keyboard, also when what was
    /// just opened shows only now.
    pub(in crate::native_ui) fn leave_keyboard(&mut self) {
        self.terminal_open_focus = None;
        self.browser_chrome.open_focus = None;
    }

    /// Called as a window draws: the window the user is in hands the
    /// keyboard to the terminal they just opened.
    pub(super) fn apply_terminal_open_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.terminal_open_focus.clone() else {
            return;
        };
        // A press that may become a drag ends first.
        if !window.is_window_active() || self.gesture_active() {
            return;
        }
        let screen = self
            .terminals
            .get(&panel)
            .is_some_and(|pane| pane.frame.is_some());
        match opened(&self.document, &panel, screen) {
            Opened::Wait => {}
            Opened::Drop => self.terminal_open_focus = None,
            Opened::Focus(node) => {
                self.terminal_open_focus = None;
                self.focus_terminal(&panel, &node, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Opened, opened};
    use cate_model::{
        Batch, DockId, Document, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    };

    fn panel(kind: PanelKind) -> Panel {
        Panel {
            kind,
            title: "Panel".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        }
    }

    fn apply(document: &mut Document, operation: Operation) {
        let batch = Batch {
            operations: vec![operation],
            discard: Default::default(),
        };
        document
            .apply_batch(&batch, |_| Ok(()))
            .expect("valid edit");
    }

    #[test]
    fn a_terminal_takes_focus_once_its_edit_lands_and_a_surface_waits() {
        let id = PanelId::new("terminal-a").unwrap();
        let mut document = Document::default();
        assert_eq!(opened(&document, &id, true), Opened::Wait);
        apply(
            &mut document,
            Operation::CreatePanel {
                id: id.clone(),
                panel: panel(PanelKind::Surface),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("stack-a").unwrap(),
                },
            },
        );
        assert_eq!(opened(&document, &id, true), Opened::Wait);
        apply(
            &mut document,
            Operation::ReplacePanel {
                id: id.clone(),
                panel: panel(PanelKind::Terminal),
            },
        );
        assert_eq!(opened(&document, &id, false), Opened::Wait);
        assert_eq!(opened(&document, &id, true), Opened::Focus(None));
        apply(
            &mut document,
            Operation::ReplacePanel {
                id: id.clone(),
                panel: panel(PanelKind::Editor),
            },
        );
        assert_eq!(opened(&document, &id, true), Opened::Drop);
    }
}

#[cfg(test)]
#[path = "terminal_open_focus/phase2_host_focus.rs"]
mod phase2_host_focus;
