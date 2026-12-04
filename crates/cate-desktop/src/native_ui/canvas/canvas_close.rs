//! Closing a canvas panel removes the canvas and the panels on it, so the
//! view asks first; with another canvas left, the panels can move there
//! instead (legacy `panels/canvas/confirmClose.ts` and the desktop dialog).

use super::{WorkspaceCanvas, panel_drag::fresh_ids, panel_drag::fresh_node};
use cate_model::{CanvasId, Document, PanelId, PanelKind, Placement, PlacementTarget, Rect};
use gpui_kit::{Context, PromptLevel, Window};

#[derive(Debug, PartialEq)]
struct CanvasClose {
    /// Each panel on the canvas with the rectangle of its node.
    contained: Vec<(PanelId, Rect)>,
    /// Another canvas the panels can move to.
    move_to: Option<CanvasId>,
}

fn canvas_close(document: &Document, panel: &PanelId) -> Option<CanvasClose> {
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
        .values()
        .filter_map(|record| record.canvas.as_ref())
        .find(|other| **other != canvas && document.canvases.contains_key(*other))
        .cloned();
    Some(CanvasClose { contained, move_to })
}

fn plural(count: usize) -> String {
    match count {
        1 => "1 open panel".into(),
        count => format!("{count} open panels"),
    }
}

impl WorkspaceCanvas {
    /// Closes a canvas panel after asking, as the desktop did. False for any
    /// other panel.
    pub(super) fn close_canvas_tab(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(close) = canvas_close(&self.document, panel) else {
            return false;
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
        let panel = panel.clone();
        cx.spawn(async move |view, cx| {
            let answer = answer.await;
            let _ = view.update(cx, |view, cx| {
                match (answer, can_move) {
                    (Ok(0), true) => view.close_canvas(&panel, close, true),
                    (Ok(0), false) | (Ok(1), true) => view.close_canvas(&panel, close, false),
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Each moved panel lands as its own node where its node was; the canvas
    /// then closes with whatever is still on it, its terminals included.
    fn close_canvas(&mut self, panel: &PanelId, close: CanvasClose, move_panels: bool) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        if let (true, Some(target)) = (move_panels, close.move_to) {
            for (moved, rect) in close.contained {
                let (Some((stack, _)), Some(node)) = (fresh_ids(), fresh_node()) else {
                    return;
                };
                let destination = PlacementTarget::CanvasNode {
                    canvas: target.clone(),
                    node,
                    stack,
                    rect,
                };
                if !self.send_move(epoch.clone(), &moved, destination) {
                    return;
                }
            }
        }
        self.remove_terminal(panel, true);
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
            canvas_close(&document, &id("first")),
            Some(CanvasClose {
                contained: vec![(id("terminal"), RECT)],
                move_to: None,
            })
        );
        assert_eq!(canvas_close(&document, &id("terminal")), None);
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
            canvas_close(&document, &id("first")).unwrap().move_to,
            Some(CanvasId::new("two").unwrap())
        );
        assert_eq!(
            canvas_close(&document, &id("second")),
            Some(CanvasClose {
                contained: vec![],
                move_to: Some(CanvasId::new("one").unwrap()),
            })
        );
    }
}
