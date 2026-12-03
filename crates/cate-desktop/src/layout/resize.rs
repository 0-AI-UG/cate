use super::{CanvasViewport, snap::grid_coordinate};
use cate_model::{PanelSize, Point, Rect, ResizeAnchors};

#[derive(Debug, Clone, Copy)]
pub enum ResizeEdge {
    Top,
    Right,
    Bottom,
    Left,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeEdge {
    pub fn anchors(self) -> ResizeAnchors {
        use ResizeEdge::*;
        ResizeAnchors {
            right: matches!(self, Left | TopLeft | BottomLeft),
            bottom: matches!(self, Top | TopLeft | TopRight),
        }
    }

    pub fn constrain_delta(self, delta: Point) -> Point {
        use ResizeEdge::*;
        Point {
            x: if matches!(self, Top | Bottom) {
                0.0
            } else {
                delta.x
            },
            y: if matches!(self, Left | Right) {
                0.0
            } else {
                delta.y
            },
        }
    }
}

impl CanvasViewport {
    /// Converts the movement of the selected edges back into logical screen
    /// pixels, so the grab point can be re-anchored after a size limit clamps.
    pub fn resize_edge_delta(self, original: Rect, resized: Rect, edge: ResizeEdge) -> Point {
        let anchors = edge.anchors();
        let x = if anchors.right {
            resized.x - original.x
        } else {
            resized.width - original.width
        };
        let y = if anchors.bottom {
            resized.y - original.y
        } else {
            resized.height - original.height
        };
        edge.constrain_delta(Point {
            x: x * self.zoom,
            y: y * self.zoom,
        })
    }

    pub fn resize_node(
        self,
        rect: Rect,
        delta: Point,
        edge: ResizeEdge,
        minimum: PanelSize,
    ) -> Option<Rect> {
        self.resize(rect, delta, edge, minimum, false)
    }

    pub fn resize_node_to_grid(
        self,
        rect: Rect,
        delta: Point,
        edge: ResizeEdge,
        minimum: PanelSize,
    ) -> Option<Rect> {
        self.resize(rect, delta, edge, minimum, true)
    }

    fn resize(
        self,
        rect: Rect,
        delta: Point,
        edge: ResizeEdge,
        minimum: PanelSize,
        snap: bool,
    ) -> Option<Rect> {
        use ResizeEdge::*;
        let anchors = edge.anchors();
        let mut delta = edge.constrain_delta(Point {
            x: delta.x / self.zoom,
            y: delta.y / self.zoom,
        });
        if snap {
            if !matches!(edge, Top | Bottom) {
                let x = if anchors.right {
                    rect.x
                } else {
                    rect.x + rect.width
                };
                delta.x = grid_coordinate(x + delta.x) - x;
            }
            if !matches!(edge, Left | Right) {
                let y = if anchors.bottom {
                    rect.y
                } else {
                    rect.y + rect.height
                };
                delta.y = grid_coordinate(y + delta.y) - y;
            }
        }
        if !delta.x.is_finite() || !delta.y.is_finite() {
            return None;
        }
        let (x, width) = resize_axis(rect.x, rect.width, delta.x, minimum.width, anchors.right);
        let (y, height) = resize_axis(rect.y, rect.height, delta.y, minimum.height, anchors.bottom);
        let resized = Rect {
            x,
            y,
            width,
            height,
        };
        resized.is_valid().then_some(resized)
    }
}

fn resize_axis(origin: f64, size: f64, delta: f64, minimum: f64, leading: bool) -> (f64, f64) {
    // A restored undersized node can grow without jumping to the new
    // minimum. Once large enough it cannot shrink below the declared size.
    let extent = (size + if leading { -delta } else { delta }).max(minimum.min(size));
    let position = if leading {
        origin + (size - extent)
    } else {
        origin
    };
    (position, extent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Axis, Dock, Document, node_minimum};

    const FALLBACK_MINIMUM: PanelSize = PanelSize {
        width: 200.0,
        height: 120.0,
    };

    #[test]
    fn snapping_moves_only_the_grabbed_edge_at_the_current_zoom() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 800.0, 600.0).unwrap();
        let rect = Rect {
            x: 103.0,
            y: 97.0,
            width: 302.0,
            height: 203.0,
        };
        let right = viewport
            .resize_node_to_grid(
                rect,
                Point { x: 16.0, y: 75.0 },
                ResizeEdge::Right,
                FALLBACK_MINIMUM,
            )
            .unwrap();
        assert_eq!(
            right,
            Rect {
                width: 317.0,
                ..rect
            }
        );
        let corner = viewport
            .resize_node_to_grid(
                rect,
                Point { x: 16.0, y: -16.0 },
                ResizeEdge::TopLeft,
                FALLBACK_MINIMUM,
            )
            .unwrap();
        assert_eq!(
            corner,
            Rect {
                x: 120.0,
                y: 80.0,
                width: 285.0,
                height: 220.0
            }
        );
    }

    #[test]
    fn snap_to_grid_keeps_an_exact_non_grid_panel_minimum() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 800.0, 600.0).unwrap();
        let rect = Rect {
            x: 102.0,
            y: 103.0,
            width: 251.0,
            height: 213.0,
        };
        let minimum = PanelSize {
            width: 207.0,
            height: 150.0,
        };
        let result = viewport
            .resize_node_to_grid(
                rect,
                Point { x: -100.0, y: 0.0 },
                ResizeEdge::Right,
                minimum,
            )
            .unwrap();
        assert_eq!(
            result,
            Rect {
                width: 207.0,
                ..rect
            }
        );
    }

    #[test]
    fn reversing_after_a_minimum_clamp_grows_immediately() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 800.0, 600.0).unwrap();
        let rect = Rect {
            x: 30.0,
            y: 12.0,
            width: 300.0,
            height: 200.0,
        };
        let pointer = Point { x: -400.0, y: 0.0 };
        let clamped = viewport
            .resize_node(rect, pointer, ResizeEdge::Right, FALLBACK_MINIMUM)
            .unwrap();
        let applied = viewport.resize_edge_delta(rect, clamped, ResizeEdge::Right);
        assert_eq!(applied, Point { x: -200.0, y: 0.0 });
        let anchor = pointer.x - applied.x;
        let reverse = Point {
            x: pointer.x + 2.0 - anchor,
            y: 0.0,
        };
        let grown = viewport
            .resize_node(rect, reverse, ResizeEdge::Right, FALLBACK_MINIMUM)
            .unwrap();
        assert_eq!(grown.width, 201.0);
    }

    #[test]
    fn leading_edges_keep_the_opposite_corner_fixed_when_clamped_at_zoom() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 800.0, 600.0).unwrap();
        let rect = Rect {
            x: 10.0,
            y: 15.0,
            width: 400.0,
            height: 300.0,
        };
        let resized = viewport
            .resize_node(
                rect,
                Point { x: 800.0, y: 600.0 },
                ResizeEdge::TopLeft,
                FALLBACK_MINIMUM,
            )
            .unwrap();
        assert_eq!(
            resized,
            Rect {
                x: 210.0,
                y: 195.0,
                width: 200.0,
                height: 120.0
            }
        );
        assert_eq!(resized.x + resized.width, rect.x + rect.width);
        assert_eq!(resized.y + resized.height, rect.y + rect.height);
    }

    #[test]
    fn trailing_edge_growth_keeps_position_and_does_not_jump_an_undersized_node() {
        let viewport = CanvasViewport::new(Point { x: -10.0, y: 25.0 }, 0.5, 800.0, 600.0).unwrap();
        let rect = Rect {
            x: -50.0,
            y: 15.0,
            width: 100.0,
            height: 80.0,
        };
        let grown = viewport
            .resize_node(
                rect,
                Point { x: 10.0, y: 40.0 },
                ResizeEdge::Right,
                FALLBACK_MINIMUM,
            )
            .unwrap();
        assert_eq!(
            grown,
            Rect {
                width: 120.0,
                ..rect
            }
        );
        let shrunk = viewport
            .resize_node(
                rect,
                Point { x: -10.0, y: -40.0 },
                ResizeEdge::BottomRight,
                FALLBACK_MINIMUM,
            )
            .unwrap();
        assert_eq!(shrunk, rect);
    }

    #[test]
    fn mini_dock_resize_minimum_uses_the_registered_panel_dimensions() {
        use cate_model::{DockId, Panel, PanelId, PanelKind};
        let mut document = Document::default();
        let mut stack = |name: &str, kind| {
            let id = PanelId::new(name).unwrap();
            document.panels.insert(
                id.clone(),
                Panel {
                    kind,
                    title: name.into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
            );
            Dock::Stack {
                id: DockId::new(name).unwrap(),
                panels: vec![id],
            }
        };
        let dock = Dock::Split {
            id: DockId::new("split").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![
                stack("terminal", PanelKind::Terminal),
                stack("browser", PanelKind::Browser),
            ],
        };
        assert_eq!(
            node_minimum(&document.panels, &dock),
            PanelSize {
                width: 621.0,
                height: 300.0
            }
        );
    }
}
