//! Closing a canvas panel removes the canvas and the panels on it. While
//! another canvas stays, the panels can move there instead (Electron
//! `panels/canvas/close.ts`).

use super::{
    WorkspaceCanvas, closing::Stop, detached::update_in_window, panel_drag::fresh_ids,
    panel_drag::fresh_node,
};
use cate_model::{
    CanvasId, Document, PanelId, PanelKind, PanelSize, Placement, PlacementTarget, Point, Rect,
    canvas::find_free_position,
};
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

/// Each moved panel lands as its own node, where its node was if that is
/// free. A panel in `closing` goes anyway and stays behind.
fn move_targets(
    document: &Document,
    close: CanvasClose,
    closing: &[PanelId],
) -> Option<Vec<(PanelId, PlacementTarget)>> {
    let target = close.move_to?;
    let mut space = document.canvas_space(&target);
    close
        .contained
        .into_iter()
        .filter(|(panel, _)| !closing.contains(panel))
        .map(|(moved, mut rect)| {
            let size = PanelSize {
                width: rect.width,
                height: rect.height,
            };
            let origin = Point {
                x: rect.x,
                y: rect.y,
            };
            let free = find_free_position(&space, None, size, Some(origin));
            (rect.x, rect.y) = (free.x, free.y);
            space.nodes.push(rect);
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

const CHOICES: [&str; 3] = ["Move to Another Canvas", "Close All Panels", "Cancel"];

impl CanvasClose {
    /// What the question says, or `None` with nothing to choose: the usual
    /// question of a close is then the only one.
    fn detail(&self) -> Option<String> {
        self.move_to.as_ref()?;
        match self.contained.len() {
            0 => None,
            1 => Some("This canvas has 1 open panel.".into()),
            count => Some(format!("This canvas has {count} open panels.")),
        }
    }
}

/// Asks whether the panels on the canvas of `panel`, which closes with every
/// panel in `closing`, move to another canvas. The moves the person chose, or
/// `None` with nothing to choose.
pub(super) async fn ask_canvas(
    view: &WeakEntity<WorkspaceCanvas>,
    panel: &PanelId,
    closing: &[PanelId],
    cx: &mut AsyncWindowContext,
) -> Result<Option<Vec<(PanelId, PlacementTarget)>>, Stop> {
    let asked = update_in_window(view, cx, |view, window, cx| {
        let close = canvas_close(&view.document, panel, closing)?;
        let detail = close.detail()?;
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close this canvas?",
            Some(&detail),
            &CHOICES,
            cx,
        );
        Some((close, answer))
    })
    .ok_or(Stop::Kept)?;
    let Some((close, answer)) = asked else {
        return Ok(None);
    };
    match answer.await {
        Ok(0) => update_in_window(view, cx, |view, _, _| {
            move_targets(&view.document, close, closing)
        })
        .flatten()
        .map(Some)
        .ok_or(Stop::Kept),
        Ok(1) => Ok(Some(Vec::new())),
        _ => Err(Stop::Kept),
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
            target: PlacementTarget::window(WindowId::main()),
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
    fn a_canvas_asks_where_its_panels_go_only_while_another_one_stays() {
        let detail = |panels: usize, other: bool| {
            let close = CanvasClose {
                contained: (0..panels).map(|n| (id(&format!("p{n}")), RECT)).collect(),
                move_to: other.then(|| CanvasId::new("other").unwrap()),
            };
            close.detail()
        };
        assert_eq!(detail(0, true), None);
        assert_eq!(detail(2, false), None);
        assert_eq!(
            detail(1, true).as_deref(),
            Some("This canvas has 1 open panel.")
        );
        assert_eq!(
            detail(2, true).as_deref(),
            Some("This canvas has 2 open panels.")
        );
    }

    #[test]
    fn a_panel_that_closes_itself_is_not_moved_to_the_other_canvas() {
        let close = CanvasClose {
            contained: vec![(id("stays"), RECT), (id("goes"), RECT)],
            move_to: Some(CanvasId::new("other").unwrap()),
        };
        let nothing = Document::default();
        let moved = move_targets(&nothing, close, &[id("goes"), id("canvas")]).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].0, id("stays"));
    }

    #[test]
    fn moved_panels_get_their_own_free_spots() {
        let document = document(vec![
            canvas_panel("first", "one"),
            node_panel("there", "one", RECT),
        ]);
        let close = CanvasClose {
            contained: vec![(id("a"), RECT), (id("b"), RECT)],
            move_to: Some(CanvasId::new("one").unwrap()),
        };
        let mut taken = vec![RECT];
        for (_, target) in move_targets(&document, close, &[]).unwrap() {
            let PlacementTarget::CanvasNode { rect, .. } = target else {
                panic!("a canvas node");
            };
            assert!(taken.iter().all(|other| !other.overlaps(rect)), "{rect:?}");
            taken.push(rect);
        }
    }

    #[test]
    fn another_canvas_is_offered_for_the_panels() {
        let mut operations = vec![
            canvas_panel("first", "one"),
            node_panel("terminal", "one", RECT),
            canvas_panel("second", "two"),
        ];
        if let Operation::CreatePanel { target, .. } = &mut operations[2] {
            *target = PlacementTarget::window(WindowId::main());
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
