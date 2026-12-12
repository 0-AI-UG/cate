//! Closing a canvas panel removes the canvas and the panels on it, so the
//! view asks first; with another canvas left, the panels can move there
//! instead (Electron `panels/canvas/confirmClose.ts`).

use super::{WorkspaceCanvas, panel_drag::fresh_ids, panel_drag::fresh_node};
use cate_model::{CanvasId, Document, PanelId, PanelKind, Placement, PlacementTarget, Rect};
use gpui_kit::{AsyncWindowContext, PromptLevel, WeakEntity};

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

/// Each moved panel lands as its own node where its node was. A panel in
/// `closing` goes anyway and stays behind.
fn move_targets(
    close: CanvasClose,
    closing: &[PanelId],
) -> Option<Vec<(PanelId, PlacementTarget)>> {
    let target = close.move_to?;
    close
        .contained
        .into_iter()
        .filter(|(panel, _)| !closing.contains(panel))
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

impl CanvasClose {
    /// The question's detail and buttons; with a canvas to move to, the first
    /// button moves the panels and the second closes them.
    fn question(&self) -> (Option<String>, &'static [&'static str]) {
        let count = self.contained.len();
        if self.move_to.is_some() && count > 0 {
            (
                Some(format!("This canvas has {}.", plural(count))),
                &["Move to Another Canvas", "Delete All Panels", "Cancel"],
            )
        } else {
            (
                (count > 0).then(|| format!("This also closes its {}.", plural(count))),
                &["Close", "Cancel"],
            )
        }
    }
}

/// Asks about the canvas of canvas panel `panel`, which closes with every
/// panel in `closing`. The moves the person chose; `None` keeps everything.
pub(super) async fn ask_canvas(
    view: &WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    closing: &[PanelId],
    cx: &mut AsyncWindowContext,
) -> Option<Vec<(PanelId, PlacementTarget)>> {
    let asked = view
        .update_in(cx, |view, window, cx| {
            let close = canvas_close(&view.document, panel, closing)?;
            let (detail, buttons) = close.question();
            let answer = window.prompt(
                PromptLevel::Warning,
                "Close this canvas?",
                detail.as_deref(),
                buttons,
                cx,
            );
            Some((close, buttons.len() == 3, answer))
        })
        .ok()?;
    let Some((close, can_move, answer)) = asked else {
        return Some(Vec::new());
    };
    match (answer.await, can_move) {
        (Ok(0), true) => move_targets(close, closing),
        (Ok(0), false) | (Ok(1), true) => Some(Vec::new()),
        _ => None,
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
    fn the_canvas_question_counts_its_panels_like_electron() {
        let close = |panels: usize, other: bool| CanvasClose {
            contained: (0..panels).map(|n| (id(&format!("p{n}")), RECT)).collect(),
            move_to: other.then(|| CanvasId::new("other").unwrap()),
        };
        assert_eq!(
            close(0, true).question(),
            (None, ["Close", "Cancel"].as_slice())
        );
        assert_eq!(
            close(1, false).question(),
            (
                Some("This also closes its 1 open panel.".into()),
                ["Close", "Cancel"].as_slice()
            )
        );
        assert_eq!(
            close(2, true).question(),
            (
                Some("This canvas has 2 open panels.".into()),
                ["Move to Another Canvas", "Delete All Panels", "Cancel"].as_slice()
            )
        );
    }

    #[test]
    fn a_panel_that_closes_itself_is_not_moved_to_the_other_canvas() {
        let close = CanvasClose {
            contained: vec![(id("stays"), RECT), (id("goes"), RECT)],
            move_to: Some(CanvasId::new("other").unwrap()),
        };
        let moved = move_targets(close, &[id("goes"), id("canvas")]).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].0, id("stays"));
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
