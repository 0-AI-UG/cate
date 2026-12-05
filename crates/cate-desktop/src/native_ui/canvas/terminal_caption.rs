//! A terminal tab renamed from its tab menu (legacy `useDockTabActions`
//! Rename, edited in place in the tab). A terminal on this canvas whose
//! session is current saves the title as its session-bound caption, which
//! the runtime confirms against that session; any other panel keeps the
//! layout title the tab menu writes.

use super::WorkspaceCanvas;
use crate::native_ui::{
    terminal_caption_session::{TerminalCaptionChange, TerminalCaptionTarget},
    worker::Request,
};
use cate_model::{CanvasId, Document, EpochId, PanelId, Placement};
use cate_protocol::terminal_rpc::SessionId;
use gpui_kit::{Context, Task};
use tokio::sync::oneshot;

/// A caption save in flight. A save the runtime does not confirm leaves
/// the tab's title as it was.
pub(super) struct TerminalCaptionEdit {
    target: TerminalCaptionTarget,
    _pending: Task<()>,
}

/// The caption target of the terminal `session` while it sits on `canvas`
/// and its epoch is the editable one; `None` routes a rename to the layout.
fn caption_target(
    document: &Document,
    canvas: Option<&CanvasId>,
    session: Option<&SessionId>,
    editable: Option<&EpochId>,
) -> Option<TerminalCaptionTarget> {
    let session = session.filter(|session| Some(&session.epoch) == editable)?;
    let Placement::Canvas {
        canvas: placed,
        node,
        ..
    } = document.placements().ok()?.remove(&session.panel)?
    else {
        return None;
    };
    let target = TerminalCaptionTarget {
        canvas: placed,
        node,
        session: session.clone(),
    };
    (Some(&target.canvas) == canvas && target.terminal(document).is_some()).then_some(target)
}

impl WorkspaceCanvas {
    /// Saves `title` for a renamed terminal tab through its session-bound
    /// caption. False when `panel` is no such terminal, so the caller
    /// writes a layout title instead.
    pub(super) fn rename_terminal_caption(
        &mut self,
        panel: &PanelId,
        title: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = caption_target(
            &self.document,
            self.canvas.as_ref(),
            self.terminals.get(panel).map(|pane| &pane.session.id),
            self.editable_epoch(),
        ) else {
            return false;
        };
        if self.terminal_caption.is_some() {
            return true;
        }
        let (reply, pending) = oneshot::channel();
        let sent = self.requests.try_send(Request::RenameTerminalCaption {
            folder: self.folder.clone(),
            change: Box::new(TerminalCaptionChange {
                target: target.clone(),
                title,
            }),
            reply,
        });
        if sent.is_err() {
            return true;
        }
        let session = target.session.clone();
        let task = cx.spawn(async move |view, cx| {
            let _ = pending.await;
            let _ = view.update(cx, |view, cx| {
                if view
                    .terminal_caption
                    .as_ref()
                    .is_some_and(|edit| edit.target.session == session)
                {
                    view.terminal_caption = None;
                    cx.notify();
                }
            });
        });
        self.terminal_caption = Some(TerminalCaptionEdit {
            target,
            _pending: task,
        });
        true
    }

    fn caption_session_is_current(&self, session: &SessionId) -> bool {
        self.editable_epoch() == Some(&session.epoch)
            && self
                .terminals
                .get(&session.panel)
                .is_some_and(|pane| &pane.session.id == session)
    }

    pub(super) fn reconcile_terminal_caption(&mut self) {
        if self.terminal_caption.as_ref().is_some_and(|edit| {
            (self.editable_epoch().is_some()
                && !self.caption_session_is_current(&edit.target.session))
                || edit.target.terminal(&self.document).is_none()
        }) {
            self.terminal_caption = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{
        Batch, DockId, NodeId, Operation, Panel, PanelKind, PlacementTarget, Rect, WindowId,
    };

    fn apply(document: &mut Document, operation: Operation) {
        document
            .apply_batch(
                &Batch {
                    operations: vec![operation],
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
    }

    fn panel(kind: PanelKind, canvas: Option<CanvasId>) -> Panel {
        Panel {
            kind,
            title: "Fixture Terminal".into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        }
    }

    #[test]
    fn terminal_renames_route_to_the_caption_only_on_this_canvas_and_epoch() {
        let canvas = CanvasId::new("fixture-canvas").unwrap();
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let mut document = Document::default();
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("canvas-panel").unwrap(),
                panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("window-stack").unwrap(),
                },
            },
        );
        for (id, kind) in [
            ("canvas-terminal", PanelKind::Terminal),
            ("canvas-editor", PanelKind::Editor),
        ] {
            apply(
                &mut document,
                Operation::CreatePanel {
                    id: PanelId::new(id).unwrap(),
                    panel: panel(kind, None),
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new(format!("{id}-node")).unwrap(),
                        stack: DockId::new(format!("{id}-stack")).unwrap(),
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 400.0,
                            height: 300.0,
                        },
                    },
                },
            );
        }
        apply(
            &mut document,
            Operation::CreatePanel {
                id: PanelId::new("docked-terminal").unwrap(),
                panel: panel(PanelKind::Terminal, None),
                target: PlacementTarget::Tab {
                    stack: DockId::new("window-stack").unwrap(),
                    index: 1,
                },
            },
        );
        let session = |panel: &str| SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        };
        let route = |session: Option<&SessionId>, canvas: Option<&CanvasId>, editable| {
            caption_target(&document, canvas, session, editable)
        };

        let terminal = session("canvas-terminal");
        let target = route(Some(&terminal), Some(&canvas), Some(&epoch)).unwrap();
        assert_eq!(target.canvas, canvas);
        assert_eq!(target.node.as_str(), "canvas-terminal-node");
        assert_eq!(target.session, terminal);

        // No session, another epoch or another canvas: the layout title.
        assert!(route(None, Some(&canvas), Some(&epoch)).is_none());
        let other_epoch = EpochId::new("other-epoch").unwrap();
        assert!(route(Some(&terminal), Some(&canvas), Some(&other_epoch)).is_none());
        assert!(route(Some(&terminal), Some(&canvas), None).is_none());
        let other_canvas = CanvasId::new("other-canvas").unwrap();
        assert!(route(Some(&terminal), Some(&other_canvas), Some(&epoch)).is_none());
        // A terminal in a window dock, or a panel that is no terminal.
        assert!(
            route(
                Some(&session("docked-terminal")),
                Some(&canvas),
                Some(&epoch)
            )
            .is_none()
        );
        assert!(route(Some(&session("canvas-editor")), Some(&canvas), Some(&epoch)).is_none());
    }
}
