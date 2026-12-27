//! The grid of a terminal shown in a canvas panel. Every client shows that
//! panel at the same size, so the grid is worked out from the size alone
//! rather than measured: computers whose letters differ slightly still agree,
//! and neither is ever in the other's way.
use crate::{Dock, Document, PanelId};

/// A character cell and a canvas panel's chrome (border, tab bar) in canvas
/// units. A view fills the panel whatever its own cell measures.
const CELL: (f64, f64) = (7.2, 14.0);
const CHROME: (f64, f64) = (2.0, 28.0);

/// The columns and rows of a terminal in a canvas panel of its own (tabs share
/// it); none in a window or a split, where each view measures its own.
pub fn canvas_grid(document: &Document, panel: &PanelId) -> Option<(u16, u16)> {
    let node = document
        .canvases
        .values()
        .flat_map(|canvas| canvas.nodes.values())
        .find(|node| matches!(&node.dock, Dock::Stack { panels, .. } if panels.contains(panel)))?;
    let cells = |length: f64, chrome: f64, cell: f64| {
        (((length - chrome) / cell + 1e-6).floor()).clamp(1.0, f64::from(u16::MAX)) as u16
    };
    Some((
        cells(node.rect.width, CHROME.0, CELL.0),
        cells(node.rect.height, CHROME.1, CELL.1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Axis, Canvas, CanvasId, CanvasNode, DockId, NodeId, Rect};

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
    fn is_left_to_each_view_in_a_split_panel() {
        let split = Dock::Split {
            id: DockId::new("x").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![stack("a", &["p1"]), stack("b", &["p2"])],
        };
        assert_eq!(
            canvas_grid(&document(split), &PanelId::new("p1").unwrap()),
            None
        );
    }
}
