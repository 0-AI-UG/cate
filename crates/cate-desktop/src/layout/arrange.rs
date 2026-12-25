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
    /// members so the caller can guard the full set when it commits.
    pub fn arrange_nodes(
        self,
        document: &Document,
        canvas: &Canvas,
        arrangement: CanvasArrangement,
        selection: Option<&BTreeSet<NodeId>>,
    ) -> Option<Vec<ArrangedNode>> {
        let selection = if arrangement == CanvasArrangement::AutoLayout {
            None
        } else {
            selection
        };
        if selection.is_some_and(|ids| ids.iter().any(|id| !canvas.nodes.contains_key(id))) {
            return None;
        }
        // Creation order, so Auto Layout and coordinate ties read oldest first.
        let nodes: Vec<_> = canvas
            .nodes_by_creation()
            .into_iter()
            .filter(|(id, _)| selection.is_none_or(|ids| ids.contains(*id)))
            .collect();
        if nodes.is_empty() || (arrangement != CanvasArrangement::AutoLayout && nodes.len() < 2) {
            return Some(Vec::new());
        }
        if nodes.iter().any(|(_, node)| !node.rect.is_valid()) {
            return None;
        }
        if arrangement == CanvasArrangement::AutoLayout {
            return auto_layout(document, nodes, self.canvas_bounds(), &[]);
        }
        let boxes = nodes.into_iter().map(|(id, node)| (id.clone(), node.rect));
        let placed = arrange_boxes(boxes.collect(), arrangement)?;
        let placed = placed.into_iter();
        Some(
            placed
                .map(|(node, rect)| ArrangedNode { node, rect })
                .collect(),
        )
    }

    /// Auto Layout for `nodes`, oldest first, below `stays` rather than over
    /// it.
    pub fn auto_layout(
        self,
        document: &Document,
        nodes: Vec<(&NodeId, &CanvasNode)>,
        stays: &[Rect],
    ) -> Option<Vec<ArrangedNode>> {
        if nodes.is_empty() {
            return Some(Vec::new());
        }
        auto_layout(document, nodes, self.canvas_bounds(), stays)
    }
}

/// Lines boxes up in a row, a column or a grid from their top left corner,
/// each at its own size.
pub fn arrange_boxes<K>(
    mut boxes: Vec<(K, Rect)>,
    arrangement: CanvasArrangement,
) -> Option<Vec<(K, Rect)>> {
    let around = Rect::around(boxes.iter().map(|(_, rect)| *rect))?;
    let start = Point {
        x: around.x,
        y: around.y,
    };
    match arrangement {
        CanvasArrangement::StackRow | CanvasArrangement::StackColumn => {
            stack(boxes, start, arrangement == CanvasArrangement::StackRow)
        }
        CanvasArrangement::TidyGrid => {
            boxes.sort_by(|(_, a), (_, b)| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
            let columns = (boxes.len() as f64).sqrt().ceil() as usize;
            let largest = |side: fn(&Rect) -> f64| {
                let sides = boxes.iter().map(|(_, rect)| side(rect));
                sides.fold(0.0, f64::max)
            };
            let (width, height) = (largest(|rect| rect.width), largest(|rect| rect.height));
            grid(boxes, start, columns, width, height, ARRANGE_GAP, false)
        }
        CanvasArrangement::AutoLayout => None,
    }
}

type Node<'a> = (&'a NodeId, &'a CanvasNode);

fn auto_layout(
    document: &Document,
    nodes: Vec<Node<'_>>,
    area: Rect,
    stays: &[Rect],
) -> Option<Vec<ArrangedNode>> {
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
        x: area.x + GRID_GAP,
        y: area.y + GRID_GAP,
    };
    let covered = Rect {
        x: start.x,
        y: start.y,
        width: columns as f64 * (width + GRID_GAP) - GRID_GAP,
        height: rows as f64 * (height + GRID_GAP) - GRID_GAP,
    };
    let start = match Rect::around(stays.iter().copied()) {
        Some(kept) if stays.iter().any(|rect| covered.overlaps(*rect)) => Point {
            x: kept.x,
            y: kept.y + kept.height + GRID_GAP,
        },
        _ => start,
    };
    let boxes = nodes.into_iter().map(|(id, node)| (id.clone(), node.rect));
    let placed = grid(
        boxes.collect(),
        start,
        columns,
        width,
        height,
        GRID_GAP,
        true,
    )?;
    let placed = placed.into_iter();
    Some(
        placed
            .map(|(node, rect)| ArrangedNode { node, rect })
            .collect(),
    )
}

fn stack<K>(mut boxes: Vec<(K, Rect)>, mut next: Point, row: bool) -> Option<Vec<(K, Rect)>> {
    // Stable sorting retains creation order when coordinates tie.
    boxes.sort_by(|(_, a), (_, b)| {
        if row {
            a.x.total_cmp(&b.x)
        } else {
            a.y.total_cmp(&b.y)
        }
    });
    let place = |(key, from): (K, Rect)| {
        let rect = Rect {
            x: next.x,
            y: next.y,
            ..from
        };
        if row {
            next.x = rect.x + rect.width + ARRANGE_GAP
        } else {
            next.y = rect.y + rect.height + ARRANGE_GAP
        }
        representable(rect).then_some((key, rect))
    };
    boxes.into_iter().map(place).collect()
}

fn grid<K>(
    boxes: Vec<(K, Rect)>,
    start: Point,
    columns: usize,
    width: f64,
    height: f64,
    gap: f64,
    uniform: bool,
) -> Option<Vec<(K, Rect)>> {
    let mut next = start;
    let place = |(index, (key, from)): (usize, (K, Rect))| {
        let rect = Rect {
            x: next.x,
            y: next.y,
            width: if uniform { width } else { from.width },
            height: if uniform { height } else { from.height },
        };
        if (index + 1).is_multiple_of(columns) {
            next.x = start.x;
            next.y = next.y + height + gap;
        } else {
            next.x = next.x + width + gap;
        }
        representable(rect).then_some((key, rect))
    };
    boxes.into_iter().enumerate().map(place).collect()
}

fn representable(rect: Rect) -> bool {
    rect.is_valid() && rect.x + rect.width > rect.x && rect.y + rect.height > rect.y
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
            ..Default::default()
        }
    }

    fn positions(plan: Vec<ArrangedNode>) -> Vec<(NodeId, Rect)> {
        plan.into_iter()
            .map(|node| (node.node, node.rect))
            .collect()
    }

    #[test]
    fn auto_layout_starts_at_viewport_and_uses_all_nodes_in_id_order() {
        let viewport =
            CanvasViewport::new(Point { x: -200.0, y: 50.0 }, 2.0, 1600.0, 1000.0).unwrap();
        let canvas = canvas(&[
            ("c", rect(-500.0, 0.0, 100.0, 100.0)),
            ("a", rect(80.0, 100.0, 100.0, 100.0)),
            ("b", rect(0.0, -40.0, 100.0, 100.0)),
        ]);
        let selection = BTreeSet::from([NodeId::new("b").unwrap()]);
        let plan = viewport
            .arrange_nodes(
                &Document::default(),
                &canvas,
                CanvasArrangement::AutoLayout,
                Some(&selection),
            )
            .unwrap();
        assert_eq!(
            positions(plan),
            [
                (NodeId::new("a").unwrap(), rect(-194.0, 56.0, 391.0, 241.0)),
                (NodeId::new("b").unwrap(), rect(203.0, 56.0, 391.0, 241.0)),
                (NodeId::new("c").unwrap(), rect(-194.0, 303.0, 391.0, 241.0)),
            ]
        );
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

    #[test]
    fn auto_layout_puts_the_grid_below_what_stays_only_when_it_would_cover_it() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 800.0, 600.0).unwrap();
        let canvas = canvas(&[("a", rect(0.0, 0.0, 100.0, 100.0))]);
        let nodes = || canvas.nodes_by_creation();
        let first = |stays: &[Rect]| {
            let plan = viewport.auto_layout(&Document::default(), nodes(), stays);
            plan.unwrap()[0].rect
        };
        let free = first(&[rect(5000.0, 0.0, 100.0, 100.0)]);
        assert_eq!((free.x, free.y), (6.0, 6.0));
        let below = first(&[
            rect(50.0, 50.0, 300.0, 200.0),
            rect(20.0, 90.0, 10.0, 400.0),
        ]);
        assert_eq!((below.x, below.y), (20.0, 496.0));
    }
}
