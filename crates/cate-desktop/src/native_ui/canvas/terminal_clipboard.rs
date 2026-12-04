//! OSC 52: a program in a terminal (vim, tmux, a remote shell) sets the
//! system clipboard, as the legacy terminal allowed. The runtime keeps the
//! latest text with a sequence; the desktop copies each sequence that
//! advances while it shows the terminal, never one it finds on attach or one
//! written while the terminal was off screen.

use super::WorkspaceCanvas;
use crate::native_ui::terminal_session::TerminalPanes;
use gpui_kit::{ClipboardItem, Context};

impl WorkspaceCanvas {
    pub(super) fn copy_terminal_clipboards(&self, next: &TerminalPanes, cx: &mut Context<Self>) {
        write_terminal_clipboard(&self.terminals, next, |item| cx.write_to_clipboard(item));
    }
}

fn write_terminal_clipboard(
    previous: &TerminalPanes,
    next: &TerminalPanes,
    write: impl FnOnce(ClipboardItem),
) {
    if let Some(text) = new_clipboard_text(previous, next) {
        write(ClipboardItem::new_string(text.to_owned()));
    }
}

/// The text of the last clipboard write that advanced between two updates
/// of the same terminal.
fn new_clipboard_text<'a>(previous: &TerminalPanes, next: &'a TerminalPanes) -> Option<&'a str> {
    next.iter()
        .filter_map(|(panel, pane)| {
            let written = pane.clipboard.as_ref()?;
            // A terminal writes the clipboard only while it is shown.
            pane.frame.as_ref()?;
            let before = previous.get(panel)?;
            (before.session.id == pane.session.id
                && before.session.terminal == pane.session.terminal
                && before
                    .clipboard
                    .as_ref()
                    .is_none_or(|seen| seen.sequence < written.sequence))
            .then_some(written.text.as_str())
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::terminal_session::TerminalPane;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::{
        terminal_rpc::{SessionId, SessionInfo, SessionState, TerminalClipboard},
        terminal_screen::{Caret, Cell, Cursor, Frame, Metadata, Shape, Size},
    };
    use std::{collections::BTreeMap, sync::Arc};

    fn pane(terminal: u64, clipboard: Option<(u64, &str)>) -> TerminalPane {
        TerminalPane {
            ports: Vec::new(),
            launch_failed: false,
            pending: false,
            exit: None,
            session: SessionInfo {
                id: SessionId {
                    epoch: EpochId::new("clipboard").unwrap(),
                    panel: PanelId::new("terminal").unwrap(),
                    generation: 1,
                },
                state: SessionState::Running,
                terminal: Some(terminal),
                launch_operation: 0,
                stop_operation: 0,
                continue_operation: 0,
                can_continue: false,
                can_resume_agent: false,
            },
            frame: Some(Arc::new(Frame {
                cursor: Cursor {
                    epoch: EpochId::new("clipboard").unwrap(),
                    terminal,
                    revision: 1,
                    viewport: 0,
                },
                size: Size {
                    rows: 1,
                    cols: 1,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                metadata: Metadata {
                    caret: Caret {
                        row: 0,
                        col: 0,
                        shape: Shape::Block,
                        blinking: false,
                    },
                    modes: 0,
                    palette: vec![[0; 3]; 269],
                    links: vec![],
                    title: String::new(),
                    history_lines: 0,
                    blocked: false,
                    clipboard_requests_denied: 0,
                },
                cells: vec![Cell::default()],
            })),
            writable: true,
            failed: false,
            scrolling: false,
            continuation_attachment: None,
            find: None,
            conversation: None,
            usage: None,
            prompt_queue: None,
            foreground: None,
            clipboard: clipboard.map(|(sequence, text)| TerminalClipboard {
                sequence,
                text: text.into(),
            }),
        }
    }

    fn panes(pane: Option<TerminalPane>) -> TerminalPanes {
        Arc::new(BTreeMap::from_iter(
            pane.map(|pane| (PanelId::new("terminal").unwrap(), pane)),
        ))
    }

    #[test]
    fn only_a_write_seen_to_advance_reaches_the_clipboard() {
        let new = |before, after| {
            new_clipboard_text(&panes(before), &panes(Some(after))).map(str::to_owned)
        };
        // Attaching to a terminal does not replay its last write.
        assert_eq!(new(None, pane(1, Some((3, "old")))), None);
        assert_eq!(
            new(Some(pane(1, None)), pane(1, Some((1, "first")))).as_deref(),
            Some("first")
        );
        assert_eq!(
            new(
                Some(pane(1, Some((1, "first")))),
                pane(1, Some((2, "second")))
            )
            .as_deref(),
            Some("second")
        );
        assert_eq!(
            new(Some(pane(1, Some((2, "same")))), pane(1, Some((2, "same")))),
            None
        );
        // A write made while the terminal is off screen is not copied.
        let mut hidden = pane(1, Some((2, "hidden")));
        hidden.frame = None;
        assert_eq!(new(Some(pane(1, Some((1, "a")))), hidden), None);
        // A new terminal in the panel starts unseen.
        assert_eq!(
            new(Some(pane(1, Some((1, "a")))), pane(2, Some((5, "b")))),
            None
        );
    }

    #[test]
    fn a_terminal_clipboard_offer_is_delivered_once_during_its_attachment() {
        let attached = panes(Some(pane(1, Some((4, "old clipboard")))));
        let written = panes(Some(pane(1, Some((5, "from tmux")))));
        let detached = panes(None);
        let mut retired = pane(1, Some((6, "late retired write")));
        retired.frame = None;
        let retired = panes(Some(retired));
        let reattached = panes(Some(pane(2, Some((1, "new session history")))));
        let next_write = panes(Some(pane(2, Some((2, "new visible clipboard")))));
        let delivered = |previous, next| {
            let mut text = None;
            write_terminal_clipboard(previous, next, |item| text = Some(item.text().unwrap()));
            text
        };

        assert_eq!(delivered(&detached, &attached), None);
        assert_eq!(delivered(&attached, &written).as_deref(), Some("from tmux"));
        assert_eq!(delivered(&written, &written), None);
        assert_eq!(delivered(&written, &detached), None);
        assert_eq!(delivered(&detached, &retired), None);
        assert_eq!(delivered(&retired, &reattached), None);
        assert_eq!(
            delivered(&reattached, &next_write).as_deref(),
            Some("new visible clipboard")
        );
    }
}
