use super::CanvasViewport;
use cate_model::{Canvas, CanvasNode, Document, NodeId, Point, Rect, node_minimum};
use std::collections::BTreeSet;

const GRID_GAP: f64 = 6.0;
const ARRANGE_GAP: f64 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasArrangement {
    AutoLayout,
    StackRow,
    StackColumn,
    TidyGrid,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArrangedNode {
    pub node: NodeId,
    pub rect: Rect,
}

impl CanvasViewport {
    /// Plans a layout in canvas coordinates. The plan includes unchanged
    /// members so the caller can guard the full set when it commits. Only
    /// the nodes in `movable` take part, or all of them without one.
    pub fn arrange_nodes(
        self,
        document: &Document,
        canvas: &Canvas,
        arrangement: CanvasArrangement,
        movable: Option<&BTreeSet<NodeId>>,
    ) -> Option<Vec<ArrangedNode>> {
        if movable.is_some_and(|ids| ids.iter().any(|id| !canvas.nodes.contains_key(id))) {
            return None;
        }
        // Creation order, so Auto Layout and coordinate ties read oldest first.
        let mut nodes: Vec<_> = canvas
            .nodes_by_creation()
            .into_iter()
            .filter(|(id, _)| movable.is_none_or(|ids| ids.contains(*id)))
            .collect();
        if nodes.is_empty() || (arrangement != CanvasArrangement::AutoLayout && nodes.len() < 2) {
            return Some(Vec::new());
        }
        if nodes.iter().any(|(_, node)| !node.rect.is_valid()) {
            return None;
        }
        if arrangement == CanvasArrangement::AutoLayout {
            return auto_layout(document, nodes, self.canvas_bounds());
        }

        let start = Point {
            x: nodes
                .iter()
                .map(|(_, node)| node.rect.x)
                .fold(f64::INFINITY, f64::min),
            y: nodes
                .iter()
                .map(|(_, node)| node.rect.y)
                .fold(f64::INFINITY, f64::min),
        };
        match arrangement {
            CanvasArrangement::StackRow | CanvasArrangement::StackColumn => {
                stack(nodes, start, arrangement == CanvasArrangement::StackRow)
            }
            CanvasArrangement::TidyGrid => {
                nodes.sort_by(|(_, a), (_, b)| {
                    a.rect
                        .y
                        .total_cmp(&b.rect.y)
                        .then_with(|| a.rect.x.total_cmp(&b.rect.x))
                });
                let columns = (nodes.len() as f64).sqrt().ceil() as usize;
                let width = nodes
                    .iter()
                    .map(|(_, node)| node.rect.width)
                    .fold(0.0, f64::max);
                let height = nodes
                    .iter()
                    .map(|(_, node)| node.rect.height)
                    .fold(0.0, f64::max);
                grid(nodes, start, columns, width, height, ARRANGE_GAP, false)
            }
            CanvasArrangement::AutoLayout => unreachable!("handled above"),
        }
    }
}

type Node<'a> = (&'a NodeId, &'a CanvasNode);

/// A grid at the canvas origin, sized to the visible `area` (legacy
/// `autoLayout`).
fn auto_layout(document: &Document, nodes: Vec<Node<'_>>, area: Rect) -> Option<Vec<ArrangedNode>> {
    let count = nodes.len();
    let aspect = area.width / area.height.max(1.0);
    let columns = ((count as f64 * aspect).sqrt().round() as usize).clamp(1, count);
    let rows = count.div_ceil(columns);
    let (min_width, min_height) =
        nodes
            .iter()
            .fold((240.0_f64, 160.0_f64), |(width, height), (_, node)| {
                let minimum = node_minimum(&document.panels, &node.dock);
                (width.max(minimum.width), height.max(minimum.height))
            });
    let width = ((area.width - GRID_GAP * (columns + 1) as f64) / columns as f64).max(min_width);
    let height = ((area.height - GRID_GAP * (rows + 1) as f64) / rows as f64)
        .min(width * 0.72)
        .max(min_height);
    let start = Point {
        x: GRID_GAP,
        y: GRID_GAP,
    };
    grid(nodes, start, columns, width, height, GRID_GAP, true)
}

fn stack(mut nodes: Vec<Node<'_>>, mut next: Point, row: bool) -> Option<Vec<ArrangedNode>> {
    // Stable sorting retains creation order when coordinates tie.
    nodes.sort_by(|(_, a), (_, b)| {
        if row {
            a.rect.x.total_cmp(&b.rect.x)
        } else {
            a.rect.y.total_cmp(&b.rect.y)
        }
    });
    nodes
        .into_iter()
        .map(|(id, node)| {
            let rect = Rect {
                x: next.x,
                y: next.y,
                ..node.rect
            };
            if row {
                next.x = rect.x + rect.width + ARRANGE_GAP
            } else {
                next.y = rect.y + rect.height + ARRANGE_GAP
            }
            arranged(id, rect)
        })
        .collect()
}

fn grid(
    nodes: Vec<Node<'_>>,
    start: Point,
    columns: usize,
    width: f64,
    height: f64,
    gap: f64,
    uniform: bool,
) -> Option<Vec<ArrangedNode>> {
    let mut next = start;
    nodes
        .into_iter()
        .enumerate()
        .map(|(index, (id, node))| {
            let rect = Rect {
                x: next.x,
                y: next.y,
                width: if uniform { width } else { node.rect.width },
                height: if uniform { height } else { node.rect.height },
            };
            if (index + 1).is_multiple_of(columns) {
                next.x = start.x;
                next.y = next.y + height + gap;
            } else {
                next.x = next.x + width + gap;
            }
            arranged(id, rect)
        })
        .collect()
}

fn arranged(id: &NodeId, rect: Rect) -> Option<ArrangedNode> {
    (rect.is_valid() && rect.x + rect.width > rect.x && rect.y + rect.height > rect.y).then(|| {
        ArrangedNode {
            node: id.clone(),
            rect,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{BROWSER_DEFINITION, Dock, DockId, Panel, PanelId, PanelKind};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn canvas(nodes: &[(&str, Rect)]) -> Canvas {
        Canvas {
            nodes: nodes
                .iter()
                .map(|&(name, rect)| {
                    (
                        NodeId::new(name).unwrap(),
                        CanvasNode {
                            creation: 0,
                            rect,
                            dock: Dock::Stack {
                                id: DockId::new(name).unwrap(),
                                panels: vec![PanelId::new(name).unwrap()],
                            },
                        },
                    )
                })
                .collect(),
        }
    }

    fn positions(plan: Vec<ArrangedNode>) -> Vec<(NodeId, Rect)> {
        plan.into_iter()
            .map(|node| (node.node, node.rect))
            .collect()
    }

    #[test]
    fn auto_layout_starts_at_the_canvas_origin_and_leaves_out_what_may_not_move() {
        let viewport =
            CanvasViewport::new(Point { x: -200.0, y: 50.0 }, 2.0, 1600.0, 1000.0).unwrap();
        let canvas = canvas(&[
            ("c", rect(-500.0, 0.0, 100.0, 100.0)),
            ("a", rect(80.0, 100.0, 100.0, 100.0)),
            ("b", rect(0.0, -40.0, 100.0, 100.0)),
        ]);
        let plan = |movable: Option<&BTreeSet<NodeId>>| {
            let plan = viewport.arrange_nodes(
                &Document::default(),
                &canvas,
                CanvasArrangement::AutoLayout,
                movable,
            );
            positions(plan.unwrap())
        };
        assert_eq!(
            plan(None),
            [
                (NodeId::new("a").unwrap(), rect(6.0, 6.0, 391.0, 241.0)),
                (NodeId::new("b").unwrap(), rect(403.0, 6.0, 391.0, 241.0)),
                (NodeId::new("c").unwrap(), rect(6.0, 253.0, 391.0, 241.0)),
            ]
        );
        let unlocked = BTreeSet::from([NodeId::new("b").unwrap(), NodeId::new("c").unwrap()]);
        let moved: Vec<_> = plan(Some(&unlocked))
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(moved, Vec::from_iter(unlocked));
    }

    #[test]
    fn auto_layout_expands_grid_for_panel_minimum_in_a_small_viewport() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 100.0, 100.0).unwrap();
        let canvas = canvas(&[
            ("a", rect(0.0, 0.0, 500.0, 500.0)),
            ("b", rect(500.0, 0.0, 200.0, 200.0)),
        ]);
        let mut document = Document::default();
        document.panels.insert(
            PanelId::new("a").unwrap(),
            Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
        let plan = viewport
            .arrange_nodes(&document, &canvas, CanvasArrangement::AutoLayout, None)
            .unwrap();
        let minimum = BROWSER_DEFINITION.minimum_size;
        assert!(
            plan.iter()
                .all(|node| node.rect.width == minimum.width && node.rect.height == minimum.height)
        );
        assert_eq!(plan[1].rect.y, plan[0].rect.y + minimum.height + GRID_GAP);
    }

    #[test]
    fn stack_uses_selection_anchor_axis_order_and_original_sizes() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 100.0, 100.0).unwrap();
        let a = NodeId::new("a").unwrap();
        let b = NodeId::new("b").unwrap();
        let canvas = canvas(&[
            ("b", rect(400.0, 50.0, 200.0, 100.0)),
            ("a", rect(100.0, 80.0, 100.0, 300.0)),
            ("remote", rect(-500.0, -500.0, 100.0, 100.0)),
        ]);
        let selection = BTreeSet::from([a.clone(), b.clone()]);
        let document = Document::default();
        let row = viewport
            .arrange_nodes(
                &document,
                &canvas,
                CanvasArrangement::StackRow,
                Some(&selection),
            )
            .unwrap();
        assert_eq!(
            positions(row),
            [
                (a.clone(), rect(100.0, 50.0, 100.0, 300.0)),
                (b.clone(), rect(216.0, 50.0, 200.0, 100.0))
            ]
        );
        let column = viewport
            .arrange_nodes(
                &document,
                &canvas,
                CanvasArrangement::StackColumn,
                Some(&selection),
            )
            .unwrap();
        assert_eq!(
            positions(column),
            [
                (b, rect(100.0, 50.0, 200.0, 100.0)),
                (a, rect(100.0, 166.0, 100.0, 300.0))
            ]
        );
    }

    #[test]
    fn tidy_grid_uses_reading_order_and_widest_and_tallest_cell_extents() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 100.0, 100.0).unwrap();
        let canvas = canvas(&[
            ("c", rect(0.0, 50.0, 100.0, 100.0)),
            ("b", rect(100.0, 0.0, 100.0, 150.0)),
            ("a", rect(100.0, 0.0, 200.0, 100.0)),
        ]);
        let plan = viewport
            .arrange_nodes(
                &Document::default(),
                &canvas,
                CanvasArrangement::TidyGrid,
                None,
            )
            .unwrap();
        assert_eq!(
            positions(plan),
            [
                (NodeId::new("a").unwrap(), rect(0.0, 0.0, 200.0, 100.0)),
                (NodeId::new("b").unwrap(), rect(216.0, 0.0, 100.0, 150.0)),
                (NodeId::new("c").unwrap(), rect(0.0, 166.0, 100.0, 100.0)),
            ]
        );
    }

    #[test]
    fn arrangement_rejects_missing_selections_and_unrepresentable_extents() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 100.0, 100.0).unwrap();
        let canvas = canvas(&[
            ("a", rect(f64::MAX / 2.0, 0.0, 1.0, 100.0)),
            ("b", rect(f64::MAX / 2.0, 0.0, 1.0, 100.0)),
        ]);
        let document = Document::default();
        assert!(
            viewport
                .arrange_nodes(&document, &canvas, CanvasArrangement::StackRow, None)
                .is_none()
        );
        let missing = BTreeSet::from([NodeId::new("missing").unwrap()]);
        assert!(
            viewport
                .arrange_nodes(
                    &document,
                    &canvas,
                    CanvasArrangement::TidyGrid,
                    Some(&missing)
                )
                .is_none()
        );
        let single = BTreeSet::from([NodeId::new("a").unwrap()]);
        assert_eq!(
            viewport.arrange_nodes(
                &document,
                &canvas,
                CanvasArrangement::StackColumn,
                Some(&single)
            ),
            Some(Vec::new())
        );
    }
}
