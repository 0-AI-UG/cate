//! Closing a canvas panel removes the canvas and the panels on it, so the
//! view asks first; with another canvas left, the panels can move there
//! instead (legacy `panels/canvas/confirmClose.ts` and the desktop dialog).

use super::{
    WorkspaceCanvas, editor_close::AfterUnsaved, panel_drag::fresh_ids, panel_drag::fresh_node,
};
use crate::native_ui::worker::Request;
use cate_model::{CanvasId, Document, PanelId, PanelKind, Placement, PlacementTarget, Rect};
use gpui_kit::{Context, PromptLevel, Window};
use std::collections::VecDeque;

#[derive(Debug, PartialEq)]
struct CanvasClose {
    /// Each panel on the canvas with the rectangle of its node.
    contained: Vec<(PanelId, Rect)>,
    /// Another canvas the panels can move to, not one closing with it.
    move_to: Option<CanvasId>,
}

fn canvas_close(document: &Document, panel: &PanelId, closing: &[PanelId]) -> Option<CanvasClose> {
    let canvas = document
        .panels
        .get(panel)
        .filter(|record| record.kind == PanelKind::Canvas)?
        .canvas
        .clone()?;
    let contained = document
        .placements()
        .ok()?
        .into_iter()
        .filter_map(|(id, placement)| match placement {
            Placement::Canvas {
                canvas: on, node, ..
            } if on == canvas => Some((id, document.canvases.get(&on)?.nodes.get(&node)?.rect)),
            _ => None,
        })
        .collect();
    let move_to = document
        .panels
        .iter()
        .filter(|(id, _)| !closing.contains(id))
        .filter_map(|(_, record)| record.canvas.as_ref())
        .find(|other| **other != canvas && document.canvases.contains_key(*other))
        .cloned();
    Some(CanvasClose { contained, move_to })
}

/// Each moved panel lands as its own node where its node was.
fn move_targets(close: CanvasClose) -> Option<Vec<(PanelId, PlacementTarget)>> {
    let target = close.move_to?;
    close
        .contained
        .into_iter()
        .map(|(moved, rect)| {
            let ((stack, _), node) = (fresh_ids()?, fresh_node()?);
            Some((
                moved,
                PlacementTarget::CanvasNode {
                    canvas: target.clone(),
                    node,
                    stack,
                    rect,
                },
            ))
        })
        .collect()
}

fn plural(count: usize) -> String {
    match count {
        1 => "1 open panel".into(),
        count => format!("{count} open panels"),
    }
}

/// The person's answer for one canvas: move its panels, or close them with it.
type Decision = (PanelId, Vec<(PanelId, PlacementTarget)>);

impl WorkspaceCanvas {
    /// Closes a canvas panel after asking, as the desktop did. False for any
    /// other panel.
    pub(super) fn close_canvas_tab(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if canvas_close(&self.document, panel, &[]).is_none() {
            return false;
        }
        self.close_with_canvases(vec![panel.clone()], window, cx);
        true
    }

    /// Closes several tabs, canvas tabs among them (Close Others, Close to
    /// the Right, Close All): each canvas asks about its panels in turn and
    /// Cancel keeps every tab, as a declined legacy close guard kept the
    /// whole close. Panels cannot move to a canvas closing with them. The
    /// other tabs then close as `close_tabs` closes them.
    pub(super) fn close_with_canvases(
        &mut self,
        panels: Vec<PanelId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (canvases, rest): (Vec<_>, Vec<_>) = panels.into_iter().partition(|panel| {
            self.document
                .panels
                .get(panel)
                .is_some_and(|record| record.kind == PanelKind::Canvas)
        });
        let closing = canvases.clone();
        self.ask_canvas_close(canvases.into(), closing, Vec::new(), rest, window, cx);
    }

    fn ask_canvas_close(
        &mut self,
        mut pending: VecDeque<PanelId>,
        closing: Vec<PanelId>,
        mut decided: Vec<Decision>,
        rest: Vec<PanelId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = pending.pop_front() else {
            for (panel, moves) in decided {
                // An unsaved Editor staying on the canvas asks first.
                let staying: Vec<PanelId> = canvas_close(&self.document, &panel, &closing)
                    .map(|close| close.contained)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(id, _)| id)
                    .filter(|id| !moves.iter().any(|(moved, _)| moved == id))
                    .collect();
                let after = AfterUnsaved::Canvas(panel.clone(), moves.clone());
                if !self.ask_unsaved(&staying, after, window, cx) {
                    self.close_canvas(&panel, moves);
                }
            }
            self.close_tabs(&rest, window, cx);
            return;
        };
        let Some(close) = canvas_close(&self.document, &panel, &closing) else {
            return self.ask_canvas_close(pending, closing, decided, rest, window, cx);
        };
        let count = close.contained.len();
        let can_move = close.move_to.is_some() && count > 0;
        let detail = if can_move {
            format!(
                "This canvas contains {}. What would you like to do with them?",
                plural(count)
            )
        } else if count > 0 {
            format!("Closing it will also close its {}.", plural(count))
        } else {
            "This canvas has no open panels.".into()
        };
        let buttons: &[&str] = if can_move {
            &["Move to Another Canvas", "Delete All Panels", "Cancel"]
        } else {
            &["Close", "Cancel"]
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close this canvas?",
            Some(&detail),
            buttons,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                let moves = match (answer, can_move) {
                    (Ok(0), true) => match move_targets(close) {
                        Some(moves) => moves,
                        None => return,
                    },
                    (Ok(0), false) | (Ok(1), true) => Vec::new(),
                    _ => return,
                };
                decided.push((panel, moves));
                view.ask_canvas_close(pending, closing, decided, rest, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The moves and the close go as one batch, one undoable step; the
    /// canvas closes with whatever is still on it, its terminals included.
    pub(super) fn close_canvas(&mut self, panel: &PanelId, moves: Vec<(PanelId, PlacementTarget)>) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        self.layout_send_failed = self
            .requests
            .try_send(Request::CloseCanvas {
                folder: self.folder.clone(),
                epoch,
                panel: panel.clone(),
                moves,
            })
            .is_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Batch, DockId, NodeId, Operation, Panel, WindowId};

    fn id(name: &str) -> PanelId {
        PanelId::new(name).unwrap()
    }
    fn canvas_panel(name: &str, canvas: &str) -> Operation {
        Operation::CreatePanel {
            id: id(name),
            panel: Panel {
                kind: PanelKind::Canvas,
                title: name.into(),
                canvas: Some(CanvasId::new(canvas).unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }
    }
    fn node_panel(name: &str, canvas: &str, rect: Rect) -> Operation {
        Operation::CreatePanel {
            id: id(name),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: name.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::CanvasNode {
                canvas: CanvasId::new(canvas).unwrap(),
                node: NodeId::new(name).unwrap(),
                stack: DockId::new(name).unwrap(),
                rect,
            },
        }
    }
    fn document(operations: Vec<Operation>) -> Document {
        let mut document = Document::default();
        document
            .apply_batch(
                &Batch {
                    operations,
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        document
    }
    const RECT: Rect = Rect {
        x: 20.0,
        y: 40.0,
        width: 300.0,
        height: 200.0,
    };

    #[test]
    fn closing_the_only_canvas_lists_its_panels_without_a_move_target() {
        let document = document(vec![
            canvas_panel("first", "one"),
            node_panel("terminal", "one", RECT),
        ]);
        assert_eq!(
            canvas_close(&document, &id("first"), &[]),
            Some(CanvasClose {
                contained: vec![(id("terminal"), RECT)],
                move_to: None,
            })
        );
        assert_eq!(canvas_close(&document, &id("terminal"), &[]), None);
    }

    #[test]
    fn another_canvas_is_offered_for_the_panels() {
        let mut operations = vec![
            canvas_panel("first", "one"),
            node_panel("terminal", "one", RECT),
            canvas_panel("second", "two"),
        ];
        if let Operation::CreatePanel { target, .. } = &mut operations[2] {
            *target = PlacementTarget::Tab {
                stack: DockId::new("main").unwrap(),
                index: 1,
            };
        }
        let document = document(operations);
        assert_eq!(
            canvas_close(&document, &id("first"), &[]).unwrap().move_to,
            Some(CanvasId::new("two").unwrap())
        );
        // A canvas closing in the same Close Others is no destination.
        assert_eq!(
            canvas_close(&document, &id("first"), &[id("first"), id("second")])
                .unwrap()
                .move_to,
            None
        );
        assert_eq!(
            canvas_close(&document, &id("second"), &[]),
            Some(CanvasClose {
                contained: vec![],
                move_to: Some(CanvasId::new("one").unwrap()),
            })
        );
    }
}
