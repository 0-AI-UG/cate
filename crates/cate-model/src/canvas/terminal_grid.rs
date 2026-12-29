//! The grid of a terminal shown in a canvas panel. Every client shows that
//! panel at the same size, so the grid is worked out from the size alone
//! rather than measured: computers whose letters differ slightly still agree,
//! and neither is ever in the other's way.
use super::dock_frames;
use crate::{Dock, Document, PanelId, Rect};

/// A character cell, a canvas panel's border, the tab bar of each of its panes
/// and the strip a split one is grabbed by, in canvas units. A view fills its
/// pane whatever its own cell measures.
const CELL: (f64, f64) = (7.2, 14.0);
const BORDER: f64 = 2.0;
/// The tab bar of each pane of a canvas panel.
pub const NODE_TAB_BAR: f64 = 26.0;
/// The strip over a split canvas panel.
pub const NODE_GRAB_STRIP: f64 = 22.0;

/// The columns and rows of a terminal in a canvas panel, split or not (tabs
/// share it); none in a window, where each view measures its own.
pub fn canvas_grid(document: &Document, panel: &PanelId) -> Option<(u16, u16)> {
    let pane = document
        .canvases
        .values()
        .flat_map(|canvas| canvas.nodes.values())
        .find_map(|node| {
            let strip = match node.dock {
                Dock::Split { .. } => NODE_GRAB_STRIP,
                Dock::Stack { .. } => 0.0,
            };
            let inner = Rect {
                x: 0.0,
                y: 0.0,
                width: (node.rect.width - BORDER).max(0.0),
                height: (node.rect.height - BORDER - strip).max(0.0),
            };
            dock_frames(&node.dock, inner)
                .stacks
                .into_iter()
                .find(|frame| frame.panels.contains(panel))
                .map(|frame| frame.rect)
        })?;
    let cells = |length: f64, cell: f64| {
        ((length / cell + 1e-6).floor()).clamp(1.0, f64::from(u16::MAX)) as u16
    };
    Some((
        cells(pane.width, CELL.0),
        cells(pane.height - NODE_TAB_BAR, CELL.1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Axis, Canvas, CanvasId, CanvasNode, DockId, NodeId};

    fn document(dock: Dock) -> Document {
        let mut document = Document::default();
        let mut canvas = Canvas::default();
        canvas.nodes.insert(
            NodeId::new("n").unwrap(),
            CanvasNode {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 722.0,
                    height: 448.0,
                },
                dock,
                creation: 0,
            },
        );
        document
            .canvases
            .insert(CanvasId::new("c").unwrap(), canvas);
        document
    }
    fn stack(id: &str, panels: &[&str]) -> Dock {
        Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: panels.iter().map(|p| PanelId::new(*p).unwrap()).collect(),
        }
    }

    #[test]
    fn follows_from_the_size_of_the_canvas_panel_tabbed_or_not() {
        let panel = PanelId::new("p1").unwrap();
        for panels in [&["p1"][..], &["p2", "p1"][..]] {
            assert_eq!(
                canvas_grid(&document(stack("s", panels)), &panel),
                Some((100, 30))
            );
        }
    }

    #[test]
    fn follows_from_the_pane_in_a_split_panel() {
        let panel = PanelId::new("p1").unwrap();
        let beside = Dock::Split {
            id: DockId::new("x").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.25, 0.75],
            children: vec![stack("a", &["p2"]), stack("b", &["p1"])],
        };
        // 719 of 720 units are shared out, under the grab strip.
        assert_eq!(
            canvas_grid(&document(beside.clone()), &panel),
            Some((74, 28))
        );
        let below = Dock::Split {
            id: DockId::new("y").unwrap(),
            axis: Axis::Vertical,
            ratios: vec![0.5, 0.5],
            children: vec![stack("c", &["p3"]), beside],
        };
        assert_eq!(canvas_grid(&document(below), &panel), Some((74, 13)));
    }

    #[test]
    fn is_left_to_each_view_outside_a_canvas() {
        let panel = PanelId::new("p1").unwrap();
        assert_eq!(canvas_grid(&document(stack("s", &["p2"])), &panel), None);
    }
}
