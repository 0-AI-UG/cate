use crate::{Axis, Dock, DockId, NodeId, PanelId, PlacementTarget, Point, Rect, Side};

/// A press this far below a stack's top edge counts as its tab bar.
pub const TAB_BAR_DROP_HINT: f64 = 38.0;
const EDGE_FRACTION: f64 = 0.12;
const EDGE_MAX: f64 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEdge {
    /// The tab bar: join the stack as a tab.
    Center,
    /// Split the stack on this side.
    Side(Side),
}

/// Where in `rect` a drop lands: the tab bar strip joins the stack, a band
/// along each edge splits it, and the middle is no dock target at all.
pub fn resolve_drop_edge(point: Point, rect: Rect) -> Option<DropEdge> {
    let x = point.x - rect.x;
    let y = point.y - rect.y;
    let (w, h) = (rect.width, rect.height);
    if (0.0..TAB_BAR_DROP_HINT).contains(&y) {
        return Some(DropEdge::Center);
    }
    let left_band = (w * EDGE_FRACTION).min(EDGE_MAX);
    let top_band = (h * EDGE_FRACTION).min(EDGE_MAX);
    if y < top_band && y < x && y < w - x {
        return Some(DropEdge::Side(Side::Top));
    }
    if y > h - top_band && h - y < x && h - y < w - x {
        return Some(DropEdge::Side(Side::Bottom));
    }
    if x < left_band {
        return Some(DropEdge::Side(Side::Left));
    }
    if x > w - left_band {
        return Some(DropEdge::Side(Side::Right));
    }
    None
}

/// Width of the strips along a window's left and bottom edges where a drop
/// splits the window's whole dock. Legacy WindowView drew 60 point strips but
/// tested every stack first, so they were only reachable between stacks; a
/// thin outer strip that wins over the stacks keeps both targets reachable.
pub const WINDOW_EDGE_STRIP: f64 = 20.0;

/// The window edge strip under `point` in a window dock laid out in `rect`:
/// left or bottom, as legacy WindowView. The top-left tab bar stays a tab
/// target.
pub fn resolve_window_edge(point: Point, rect: Rect) -> Option<Side> {
    let x = point.x - rect.x;
    let y = point.y - rect.y;
    if !(0.0..=rect.width).contains(&x) || !(0.0..=rect.height).contains(&y) {
        return None;
    }
    if y > rect.height - WINDOW_EDGE_STRIP {
        return Some(Side::Bottom);
    }
    (x < WINDOW_EDGE_STRIP && y >= TAB_BAR_DROP_HINT).then_some(Side::Left)
}

/// The drop that splits the whole `root` dock on `side`, with every panel of
/// the dock: the split goes beside the root node, so the new stack spans the
/// window. [`drop_placement`] makes it a no-op for a dock holding only the
/// dragged panel.
pub fn window_edge_drop(root: &Dock, side: Side) -> (DockDropTarget, Vec<PanelId>) {
    fn collect(dock: &Dock, out: &mut Vec<PanelId>) {
        match dock {
            Dock::Stack { panels, .. } => out.extend(panels.iter().cloned()),
            Dock::Split { children, .. } => {
                for child in children {
                    collect(child, out);
                }
            }
        }
    }
    let stack = match root {
        Dock::Stack { id, .. } | Dock::Split { id, .. } => id.clone(),
    };
    let mut panels = Vec::new();
    collect(root, &mut panels);
    (DockDropTarget::Split { stack, side }, panels)
}

/// A stack that can receive a drop, with its on-screen rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct DropStack<'a> {
    /// The canvas node holding the stack; `None` for a window dock.
    pub node: Option<&'a NodeId>,
    pub stack: &'a DockId,
    pub panels: &'a [PanelId],
    pub rect: Rect,
}

/// The dragged panel and where it comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropSource<'a> {
    pub panel: &'a PanelId,
    pub stack: &'a DockId,
    pub node: Option<&'a NodeId>,
    /// The whole node moves, so its own mini dock is never a target.
    pub whole_node: bool,
    /// A canvas panel never goes onto a canvas.
    pub canvas_panel: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockDropTarget {
    Tab { stack: DockId },
    Split { stack: DockId, side: Side },
}

impl DockDropTarget {
    pub fn stack(&self) -> &DockId {
        match self {
            Self::Tab { stack } | Self::Split { stack, .. } => stack,
        }
    }
}

/// Resolves the dock target under `point`. The tightest stack containing the
/// point wins. Returns the index of that stack in `stacks` with the target,
/// or `None` where the drop falls through to the canvas.
pub fn resolve_dock_drop(
    stacks: &[DropStack<'_>],
    point: Point,
    source: DropSource<'_>,
) -> Option<(usize, DockDropTarget)> {
    let (index, hit) = stacks
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            if entry.node.is_some() && source.canvas_panel {
                return false;
            }
            !(source.whole_node && entry.node.is_some() && entry.node == source.node)
        })
        .filter(|(_, entry)| contains(entry.rect, point))
        .min_by(|(_, a), (_, b)| area(a.rect).total_cmp(&area(b.rect)))?;
    let edge = resolve_drop_edge(point, hit.rect)?;
    let own_stack = hit.stack == source.stack && hit.panels.contains(source.panel);
    if own_stack && hit.panels.len() <= 1 && edge != DropEdge::Center {
        return None;
    }
    let stack = hit.stack.clone();
    Some((
        index,
        match edge {
            DropEdge::Center => DockDropTarget::Tab { stack },
            DropEdge::Side(side) => DockDropTarget::Split { stack, side },
        },
    ))
}

/// The area the drop indicator covers: the half of the stack on a split side,
/// or the tab bar strip for a tab drop.
pub fn drop_indicator(stack: Rect, target: &DockDropTarget, tab_bar: f64) -> Rect {
    let half_w = stack.width / 2.0;
    let half_h = stack.height / 2.0;
    match target {
        DockDropTarget::Tab { .. } => Rect {
            height: tab_bar.min(stack.height),
            ..stack
        },
        DockDropTarget::Split { side, .. } => match side {
            Side::Top => Rect {
                height: half_h,
                ..stack
            },
            Side::Bottom => Rect {
                y: stack.y + half_h,
                height: half_h,
                ..stack
            },
            Side::Left => Rect {
                width: half_w,
                ..stack
            },
            Side::Right => Rect {
                x: stack.x + half_w,
                width: half_w,
                ..stack
            },
        },
    }
}

/// The placement a resolved dock drop makes, or `None` for a no-op. A tab
/// joins the end of the target stack. `new_stack` and `split` name the dock
/// nodes a split creates.
pub fn drop_placement(
    panel: &PanelId,
    target_panels: &[PanelId],
    target: &DockDropTarget,
    new_stack: DockId,
    split: DockId,
) -> Option<PlacementTarget> {
    let own = target_panels.contains(panel);
    match target {
        DockDropTarget::Tab { stack } => {
            if own && target_panels.last() == Some(panel) {
                return None;
            }
            Some(PlacementTarget::Tab {
                stack: stack.clone(),
                index: target_panels.len() - usize::from(own),
            })
        }
        DockDropTarget::Split { stack, side } => {
            if own && target_panels.len() <= 1 {
                return None;
            }
            Some(PlacementTarget::Split {
                stack: stack.clone(),
                new_stack,
                split,
                axis: match side {
                    Side::Left | Side::Right => Axis::Horizontal,
                    Side::Top | Side::Bottom => Axis::Vertical,
                },
                ratio: 0.5,
                before: matches!(side, Side::Left | Side::Top),
            })
        }
    }
}

fn contains(rect: Rect, point: Point) -> bool {
    point.x >= rect.x
        && point.x <= rect.x + rect.width
        && point.y >= rect.y
        && point.y <= rect.y + rect.height
}

fn area(rect: Rect) -> f64 {
    rect.width * rect.height
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Dock, Document, Operation, Panel, PanelKind, WindowId};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }
    fn point(x: f64, y: f64) -> Point {
        Point { x, y }
    }
    fn dock(id: &str) -> DockId {
        DockId::new(id).unwrap()
    }
    fn panel(id: &str) -> PanelId {
        PanelId::new(id).unwrap()
    }

    #[test]
    fn edges_follow_the_legacy_bands() {
        let r = rect(0.0, 0.0, 400.0, 300.0);
        assert_eq!(
            resolve_drop_edge(point(200.0, 10.0), r),
            Some(DropEdge::Center)
        );
        // Below the tab bar hint the top band is min(300 * 0.12, 60) = 36.
        assert_eq!(resolve_drop_edge(point(200.0, 40.0), r), None);
        assert_eq!(
            resolve_drop_edge(point(10.0, 150.0), r),
            Some(DropEdge::Side(Side::Left))
        );
        assert_eq!(
            resolve_drop_edge(point(395.0, 150.0), r),
            Some(DropEdge::Side(Side::Right))
        );
        assert_eq!(
            resolve_drop_edge(point(200.0, 290.0), r),
            Some(DropEdge::Side(Side::Bottom))
        );
        assert_eq!(resolve_drop_edge(point(200.0, 150.0), r), None);
        let tall = rect(0.0, 0.0, 400.0, 1000.0);
        assert_eq!(
            resolve_drop_edge(point(200.0, 50.0), tall),
            Some(DropEdge::Side(Side::Top))
        );
    }

    #[test]
    fn tightest_stack_wins_and_rules_filter_targets() {
        let (a, b) = (dock("a"), dock("b"));
        let node_a = NodeId::new("na").unwrap();
        let node_b = NodeId::new("nb").unwrap();
        let pa = [panel("pa")];
        let pb = [panel("pb")];
        let stacks = [
            DropStack {
                node: Some(&node_a),
                stack: &a,
                panels: &pa,
                rect: rect(0.0, 0.0, 400.0, 400.0),
            },
            DropStack {
                node: Some(&node_b),
                stack: &b,
                panels: &pb,
                rect: rect(100.0, 100.0, 200.0, 200.0),
            },
        ];
        let source = DropSource {
            panel: &pa[0],
            stack: &a,
            node: Some(&node_a),
            whole_node: true,
            canvas_panel: false,
        };
        assert_eq!(
            resolve_dock_drop(&stacks, point(150.0, 110.0), source),
            Some((1, DockDropTarget::Tab { stack: b.clone() }))
        );
        // The dragged node's own mini dock is never a target.
        assert_eq!(resolve_dock_drop(&stacks, point(5.0, 200.0), source), None);
        // A lone tab cannot split its own stack, but still joins its tab bar.
        let tab = DropSource {
            whole_node: false,
            ..source
        };
        assert_eq!(resolve_dock_drop(&stacks, point(5.0, 200.0), tab), None);
        assert_eq!(
            resolve_dock_drop(&stacks, point(50.0, 10.0), tab),
            Some((0, DockDropTarget::Tab { stack: a.clone() }))
        );
        // Canvas panels never land in a canvas node.
        let canvas = DropSource {
            canvas_panel: true,
            ..tab
        };
        assert_eq!(
            resolve_dock_drop(&stacks, point(150.0, 110.0), canvas),
            None
        );
    }

    #[test]
    fn indicator_covers_the_split_half_or_tab_bar() {
        let r = rect(10.0, 20.0, 200.0, 100.0);
        let s = dock("s");
        let split = |side| DockDropTarget::Split {
            stack: s.clone(),
            side,
        };
        assert_eq!(
            drop_indicator(r, &split(Side::Right), 26.0),
            rect(110.0, 20.0, 100.0, 100.0)
        );
        assert_eq!(
            drop_indicator(r, &split(Side::Bottom), 26.0),
            rect(10.0, 70.0, 200.0, 50.0)
        );
        assert_eq!(
            drop_indicator(r, &DockDropTarget::Tab { stack: s.clone() }, 26.0),
            rect(10.0, 20.0, 200.0, 26.0)
        );
    }

    fn create(document: &mut Document, id: &str, target: PlacementTarget) {
        apply(
            document,
            Operation::CreatePanel {
                id: panel(id),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: id.into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target,
            },
        );
    }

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

    fn main_dock(document: &Document) -> &Dock {
        document.windows[&WindowId::main()].dock.as_ref().unwrap()
    }

    #[test]
    fn placements_reorder_move_and_split_through_the_document() {
        let mut document = Document::default();
        let s = dock("s");
        create(
            &mut document,
            "a",
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: s.clone(),
            },
        );
        create(
            &mut document,
            "b",
            PlacementTarget::Tab {
                stack: s.clone(),
                index: 1,
            },
        );
        let panels = vec![panel("a"), panel("b")];
        let tab = DockDropTarget::Tab { stack: s.clone() };
        // The last tab on its own bar stays put.
        assert_eq!(
            drop_placement(&panel("b"), &panels, &tab, dock("n"), dock("p")),
            None
        );
        let moved = drop_placement(&panel("a"), &panels, &tab, dock("n"), dock("p")).unwrap();
        apply(
            &mut document,
            Operation::MovePanel {
                id: panel("a"),
                target: moved,
            },
        );
        assert_eq!(
            main_dock(&document),
            &Dock::Stack {
                id: s.clone(),
                panels: vec![panel("b"), panel("a")],
            }
        );
        let split = DockDropTarget::Split {
            stack: s.clone(),
            side: Side::Left,
        };
        let panels = vec![panel("b"), panel("a")];
        let placement = drop_placement(&panel("a"), &panels, &split, dock("n"), dock("p")).unwrap();
        apply(
            &mut document,
            Operation::MovePanel {
                id: panel("a"),
                target: placement,
            },
        );
        assert_eq!(
            main_dock(&document),
            &Dock::Split {
                id: dock("p"),
                axis: Axis::Horizontal,
                ratios: vec![0.5, 0.5],
                children: vec![
                    Dock::Stack {
                        id: dock("n"),
                        panels: vec![panel("a")],
                    },
                    Dock::Stack {
                        id: s.clone(),
                        panels: vec![panel("b")],
                    },
                ],
            }
        );
        // A lone panel cannot split against its own stack.
        assert_eq!(
            drop_placement(&panel("a"), &[panel("a")], &split, dock("x"), dock("y")),
            None
        );
    }

    #[test]
    fn a_drop_into_an_emptied_main_window_opens_a_stack_there() {
        // Legacy dock rules: the whole window dock is a target too, into a
        // new stack of an empty window.
        let mut document = Document::default();
        create(
            &mut document,
            "a",
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: dock("s"),
            },
        );
        let detached = WindowId::new("detached").unwrap();
        apply(
            &mut document,
            Operation::MovePanel {
                id: panel("a"),
                target: PlacementTarget::Window {
                    window: detached.clone(),
                    stack: dock("d"),
                },
            },
        );
        assert_eq!(document.windows[&WindowId::main()].dock, None);
        apply(
            &mut document,
            Operation::MovePanel {
                id: panel("a"),
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: dock("back"),
                },
            },
        );
        assert_eq!(
            main_dock(&document),
            &Dock::Stack {
                id: dock("back"),
                panels: vec![panel("a")],
            }
        );
        // The emptied detached window goes with the move.
        assert!(!document.windows.contains_key(&detached));
    }

    #[test]
    fn window_edge_strips_lie_along_the_left_and_bottom() {
        let window = rect(100.0, 50.0, 800.0, 600.0);
        assert_eq!(
            resolve_window_edge(point(105.0, 300.0), window),
            Some(Side::Left)
        );
        assert_eq!(
            resolve_window_edge(point(500.0, 645.0), window),
            Some(Side::Bottom)
        );
        // The bottom-left corner splits below; the tab bar stays a tab target.
        assert_eq!(
            resolve_window_edge(point(105.0, 645.0), window),
            Some(Side::Bottom)
        );
        assert_eq!(resolve_window_edge(point(105.0, 60.0), window), None);
        assert_eq!(resolve_window_edge(point(500.0, 300.0), window), None);
        assert_eq!(resolve_window_edge(point(895.0, 300.0), window), None);
        assert_eq!(resolve_window_edge(point(50.0, 300.0), window), None);
    }

    fn split_main(document: &mut Document, id: &str, side: Side) {
        let root = main_dock(document).clone();
        let (target, panels) = window_edge_drop(&root, side);
        let placement = drop_placement(
            &panel(id),
            &panels,
            &target,
            dock(&format!("{id}-stack")),
            dock(&format!("{id}-split")),
        )
        .unwrap();
        apply(
            document,
            Operation::MovePanel {
                id: panel(id),
                target: placement,
            },
        );
    }

    #[test]
    fn a_window_edge_drop_splits_the_whole_dock() {
        let mut document = Document::default();
        create(
            &mut document,
            "a",
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: dock("s"),
            },
        );
        for (id, index) in [("b", 1), ("c", 2)] {
            create(
                &mut document,
                id,
                PlacementTarget::Tab {
                    stack: dock("s"),
                    index,
                },
            );
        }
        // Left of a single stack: a horizontal root split, the panel first.
        split_main(&mut document, "b", Side::Left);
        let left_and_rest = Dock::Split {
            id: dock("b-split"),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![
                Dock::Stack {
                    id: dock("b-stack"),
                    panels: vec![panel("b")],
                },
                Dock::Stack {
                    id: dock("s"),
                    panels: vec![panel("a"), panel("c")],
                },
            ],
        };
        assert_eq!(main_dock(&document), &left_and_rest);
        // Bottom of that split: the new stack spans both columns.
        split_main(&mut document, "c", Side::Bottom);
        assert_eq!(
            main_dock(&document),
            &Dock::Split {
                id: dock("c-split"),
                axis: Axis::Vertical,
                ratios: vec![0.5, 0.5],
                children: vec![
                    Dock::Split {
                        id: dock("b-split"),
                        axis: Axis::Horizontal,
                        ratios: vec![0.5, 0.5],
                        children: vec![
                            Dock::Stack {
                                id: dock("b-stack"),
                                panels: vec![panel("b")],
                            },
                            Dock::Stack {
                                id: dock("s"),
                                panels: vec![panel("a")],
                            },
                        ],
                    },
                    Dock::Stack {
                        id: dock("c-stack"),
                        panels: vec![panel("c")],
                    },
                ],
            }
        );
        // Moving the bottom panel to the left edge collapses the vertical
        // split first; the root it splits is then the horizontal one, which
        // stays flat with equal panes.
        split_main(&mut document, "c", Side::Left);
        assert_eq!(
            main_dock(&document),
            &Dock::Split {
                id: dock("b-split"),
                axis: Axis::Horizontal,
                ratios: vec![1.0 / 3.0; 3],
                children: vec![
                    Dock::Stack {
                        id: dock("c-stack"),
                        panels: vec![panel("c")],
                    },
                    Dock::Stack {
                        id: dock("b-stack"),
                        panels: vec![panel("b")],
                    },
                    Dock::Stack {
                        id: dock("s"),
                        panels: vec![panel("a")],
                    },
                ],
            }
        );
    }

    #[test]
    fn a_window_holding_only_the_dragged_panel_has_no_edge_drop() {
        let root = Dock::Stack {
            id: dock("s"),
            panels: vec![panel("a")],
        };
        let (target, panels) = window_edge_drop(&root, Side::Left);
        assert_eq!(
            target,
            DockDropTarget::Split {
                stack: dock("s"),
                side: Side::Left,
            }
        );
        assert_eq!(
            drop_placement(&panel("a"), &panels, &target, dock("n"), dock("p")),
            None
        );
    }
}
