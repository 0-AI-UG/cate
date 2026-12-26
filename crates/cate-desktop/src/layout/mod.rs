use cate_model::{Canvas, CanvasNode, NodeId, Point, Rect};

mod arrange;
mod mount_linger;
mod relations;
mod resize;
mod shared_resize;
mod snap;
pub use arrange::{ArrangedNode, CanvasArrangement, arrange_boxes};
pub use cate_model::canvas::{ConnectionCurve, opposite};
pub use mount_linger::MountLinger;
pub use relations::{
    CanvasRelation, LineEnd, facing_side, nearest_port, node_at_connection_end, port,
    takes_connection,
};
pub use resize::ResizeEdge;
pub use shared_resize::{SharedBorderResize, SharedResizeMember};
pub use snap::snap_node_origin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasDirection {
    Up,
    Down,
    Left,
    Right,
}

/// A client-local camera. Screen points are logical coordinates relative to the
/// top-left of the viewport. The origin is the canvas point at that corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasViewport {
    origin: Point,
    zoom: f64,
    width: f64,
    height: f64,
}

impl CanvasViewport {
    pub fn new(origin: Point, zoom: f64, width: f64, height: f64) -> Option<Self> {
        if !zoom.is_finite() || zoom <= 0.0 {
            return None;
        }
        let viewport = Self {
            origin,
            zoom,
            width,
            height,
        };
        let bounds = viewport.canvas_bounds();
        (bounds.is_valid()
            && bounds.x + bounds.width > bounds.x
            && bounds.y + bounds.height > bounds.y)
            .then_some(viewport)
    }

    pub fn screen_to_canvas(self, point: Point) -> Option<Point> {
        finite_point(
            self.origin.x + point.x / self.zoom,
            self.origin.y + point.y / self.zoom,
        )
    }

    pub fn canvas_to_screen(self, point: Point) -> Option<Point> {
        finite_point(
            (point.x - self.origin.x) * self.zoom,
            (point.y - self.origin.y) * self.zoom,
        )
    }

    /// Translates a node by a logical screen delta at this viewport's zoom.
    pub fn translate_node(self, rect: Rect, delta: Point) -> Option<Rect> {
        let moved = Rect {
            x: rect.x + delta.x / self.zoom,
            y: rect.y + delta.y / self.zoom,
            ..rect
        };
        moved.is_valid().then_some(moved)
    }

    /// Moves the canvas content by the given screen-space delta.
    pub fn pan_by(self, delta: Point) -> Option<Self> {
        let origin = self.screen_to_canvas(Point {
            x: -delta.x,
            y: -delta.y,
        })?;
        Self::new(origin, self.zoom, self.width, self.height)
    }

    /// Changes the zoom while keeping the canvas point under the screen anchor.
    pub fn zoom_at(self, anchor: Point, zoom: f64) -> Option<Self> {
        let canvas_point = self.screen_to_canvas(anchor)?;
        if zoom == self.zoom {
            return Some(self);
        }
        let origin = Point {
            x: canvas_point.x - anchor.x / zoom,
            y: canvas_point.y - anchor.y / zoom,
        };
        Self::new(origin, zoom, self.width, self.height)
    }

    /// Returns the nodes with a positive area of overlap with the viewport.
    pub fn visible_nodes(self, canvas: &Canvas) -> impl Iterator<Item = (&NodeId, &CanvasNode)> {
        self.visible_node_rects(canvas, None)
            .map(|(id, node, _)| (id, node))
    }

    pub fn visible_node_rects<'a>(
        self,
        canvas: &'a Canvas,
        preview: Option<(&'a NodeId, Rect)>,
    ) -> impl Iterator<Item = (&'a NodeId, &'a CanvasNode, Rect)> {
        self.projected_node_rects(canvas, move |id| {
            preview
                .filter(|(moved, _)| *moved == id)
                .map(|(_, rect)| rect)
        })
    }

    pub fn projected_node_rects<'a>(
        self,
        canvas: &'a Canvas,
        preview: impl Fn(&NodeId) -> Option<Rect> + 'a,
    ) -> impl Iterator<Item = (&'a NodeId, &'a CanvasNode, Rect)> {
        let bounds = self.canvas_bounds();
        canvas
            .nodes_by_creation()
            .into_iter()
            .filter_map(move |(id, node)| {
                let rect = preview(id).unwrap_or(node.rect);
                (rect.x < bounds.x + bounds.width
                    && rect.x + rect.width > bounds.x
                    && rect.y < bounds.y + bounds.height
                    && rect.y + rect.height > bounds.y)
                    .then_some((id, node, rect))
            })
    }

    /// The nodes whose panels stay mounted, a superset of the projected
    /// ones: every node within a quarter screen of the viewport, so a pan
    /// finds its neighbors ready, plus the nodes `keep` exempts (a focused
    /// node, a Browser whose page would reload). Legacy `visibleNodes.ts`.
    pub fn mounted_node_rects<'a>(
        self,
        canvas: &'a Canvas,
        preview: impl Fn(&NodeId) -> Option<Rect> + 'a,
        keep: impl Fn(&NodeId, &CanvasNode) -> bool + 'a,
    ) -> impl Iterator<Item = (&'a NodeId, &'a CanvasNode, Rect)> {
        const MARGIN_SCREENS: f64 = 0.25;
        let bounds = self.canvas_bounds();
        let (margin_x, margin_y) = (
            bounds.width * MARGIN_SCREENS,
            bounds.height * MARGIN_SCREENS,
        );
        let (left, top) = (bounds.x - margin_x, bounds.y - margin_y);
        let (right, bottom) = (
            bounds.x + bounds.width + margin_x,
            bounds.y + bounds.height + margin_y,
        );
        canvas.nodes.iter().filter_map(move |(id, node)| {
            let rect = preview(id).unwrap_or(node.rect);
            let near = rect.x + rect.width >= left
                && rect.x <= right
                && rect.y + rect.height >= top
                && rect.y <= bottom;
            (near || keep(id, node)).then_some((id, node, rect))
        })
    }

    /// Finds the next node for an arrow command, including nodes off screen.
    /// Start from the single selected node, the focused node, or the viewport
    /// center in that order. Equal scores are resolved by stable node ID.
    pub fn node_in_direction<'a>(
        self,
        canvas: &'a Canvas,
        selected: Option<&NodeId>,
        focused: Option<&NodeId>,
        direction: CanvasDirection,
    ) -> Option<&'a NodeId> {
        let reference = selected
            .and_then(|id| canvas.nodes.get(id))
            .or_else(|| focused.and_then(|id| canvas.nodes.get(id)));
        let from = match reference {
            Some(node) => center(node.rect),
            None => center(self.canvas_bounds()),
        };
        canvas
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                let to = center(node.rect);
                let dx = to.x - from.x;
                let dy = to.y - from.y;
                let (forward, sideways) = match direction {
                    CanvasDirection::Up => (-dy, dx.abs()),
                    CanvasDirection::Down => (dy, dx.abs()),
                    CanvasDirection::Left => (-dx, dy.abs()),
                    CanvasDirection::Right => (dx, dy.abs()),
                };
                // A center on either 45-degree boundary is eligible. Favor
                // direct travel by weighting sideways distance twice.
                let score = forward + 2.0 * sideways;
                (forward > 0.0 && forward >= sideways && score.is_finite()).then_some((id, score))
            })
            .min_by(|(left_id, left), (right_id, right)| {
                left.total_cmp(right).then_with(|| left_id.cmp(right_id))
            })
            .map(|(id, _)| id)
    }

    /// The canvas area this viewport shows.
    pub fn canvas_bounds(self) -> Rect {
        Rect {
            x: self.origin.x,
            y: self.origin.y,
            width: self.width / self.zoom,
            height: self.height / self.zoom,
        }
    }
}

fn center(rect: Rect) -> Point {
    Point {
        x: rect.x + rect.width / 2.0,
        y: rect.y + rect.height / 2.0,
    }
}

fn finite_point(x: f64, y: f64) -> Option<Point> {
    (x.is_finite() && y.is_finite()).then_some(Point { x, y })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Dock, DockId, PanelId};

    fn canvas_with_nodes(nodes: &[(&str, f64, f64, f64)]) -> Canvas {
        let mut canvas = Canvas::default();
        for &(name, x, y, size) in nodes {
            canvas.nodes.insert(
                NodeId::new(name).unwrap(),
                CanvasNode {
                    creation: 0,
                    rect: Rect {
                        x,
                        y,
                        width: size,
                        height: size,
                    },
                    dock: Dock::Stack {
                        id: DockId::new(name).unwrap(),
                        panels: vec![PanelId::new(name).unwrap()],
                    },
                },
            );
        }
        canvas
    }

    #[test]
    fn mounting_admits_nodes_a_quarter_screen_ahead_and_kept_nodes_anywhere() {
        let canvas = canvas_with_nodes(&[
            ("visible", 0.0, 0.0, 200.0),
            ("near", 1200.0, 0.0, 200.0),
            ("far", 1300.0, 0.0, 200.0),
            ("kept", 9000.0, 0.0, 200.0),
        ]);
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1000.0, 800.0).unwrap();
        let mounted = |viewport: CanvasViewport| {
            viewport
                .mounted_node_rects(&canvas, |_| None, |id, _| id.as_str() == "kept")
                .map(|(id, _, _)| id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(mounted(viewport), ["kept", "near", "visible"]);
        // The margin is a quarter of the screen in canvas units.
        let zoomed = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 0.5, 500.0, 400.0).unwrap();
        assert_eq!(mounted(zoomed), ["kept", "near", "visible"]);
        assert_eq!(
            mounted(viewport.pan_by(Point { x: -400.0, y: 0.0 }).unwrap()),
            ["far", "kept", "near", "visible"]
        );
        let projected: Vec<_> = viewport
            .projected_node_rects(&canvas, |_| None)
            .map(|(id, _, _)| id.as_str())
            .collect();
        assert_eq!(projected, ["visible"]);
    }

    #[test]
    fn viewport_transforms_negative_coordinates_and_pans_in_screen_units() {
        let viewport = CanvasViewport::new(Point { x: -80.0, y: -20.0 }, 2.0, 160.0, 80.0).unwrap();
        let canvas = Point { x: -60.0, y: -10.0 };
        let screen = Point { x: 40.0, y: 20.0 };
        assert_eq!(viewport.canvas_to_screen(canvas), Some(screen));
        assert_eq!(viewport.screen_to_canvas(screen), Some(canvas));

        let panned = viewport.pan_by(Point { x: 20.0, y: -10.0 }).unwrap();
        assert_eq!(
            panned.canvas_to_screen(canvas),
            Some(Point { x: 60.0, y: 10.0 })
        );
    }

    #[test]
    fn viewport_keeps_the_canvas_point_under_the_zoom_anchor() {
        let viewport = CanvasViewport::new(Point { x: -80.0, y: -20.0 }, 2.0, 160.0, 80.0).unwrap();
        let anchor = Point { x: 56.0, y: 24.0 };
        let canvas_point = viewport.screen_to_canvas(anchor).unwrap();

        for zoom in [0.5, 4.0] {
            let zoomed = viewport.zoom_at(anchor, zoom).unwrap();
            assert_eq!(zoomed.canvas_to_screen(canvas_point), Some(anchor));
            assert_eq!(
                zoomed.canvas_to_screen(Point {
                    x: canvas_point.x + 8.0,
                    y: canvas_point.y,
                }),
                Some(Point {
                    x: anchor.x + 8.0 * zoom,
                    y: anchor.y,
                })
            );
        }
    }

    #[test]
    fn viewport_culls_touching_edges_and_tracks_pan_and_zoom() {
        let viewport = CanvasViewport::new(Point { x: -20.0, y: -20.0 }, 2.0, 80.0, 80.0).unwrap();
        let canvas = canvas_with_nodes(&[
            ("inside", -2.0, -2.0, 4.0),
            ("partial", -23.0, -2.0, 4.0),
            ("touch_left", -24.0, -2.0, 4.0),
            ("touch_right", 20.0, -2.0, 4.0),
            ("touch_top", -2.0, -24.0, 4.0),
            ("touch_bottom", -2.0, 20.0, 4.0),
        ]);
        let names = |viewport: CanvasViewport| {
            viewport
                .visible_nodes(&canvas)
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(viewport), ["inside", "partial"]);

        let panned = viewport.pan_by(Point { x: 8.0, y: 0.0 }).unwrap();
        assert_eq!(names(panned), ["inside", "partial", "touch_left"]);

        let zoomed = viewport.zoom_at(Point { x: 80.0, y: 40.0 }, 4.0).unwrap();
        assert_eq!(names(zoomed), ["inside"]);
    }

    #[test]
    fn directional_navigation_picks_the_nearest_center_in_the_cone() {
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 100.0, 100.0).unwrap();
        let canvas = canvas_with_nodes(&[
            ("a", 0.0, 0.0, 100.0),
            ("right", 300.0, 20.0, 100.0),
            ("below", 10.0, 300.0, 100.0),
            ("diag", 300.0, 300.0, 100.0),
            ("closer_diagonal", 200.0, 80.0, 100.0),
            ("sideways", 10.0, -50.0, 100.0),
        ]);
        let a = NodeId::new("a").unwrap();
        let next = |direction| {
            viewport
                .node_in_direction(&canvas, None, Some(&a), direction)
                .map(NodeId::as_str)
        };
        assert_eq!(next(CanvasDirection::Right), Some("right"));
        assert_eq!(next(CanvasDirection::Down), Some("below"));
        assert_eq!(next(CanvasDirection::Left), None);
        assert_eq!(next(CanvasDirection::Up), Some("sideways"));
    }

    #[test]
    fn directional_navigation_chains_from_selection_and_uses_viewport_as_fallback() {
        let viewport = CanvasViewport::new(Point { x: 45.0, y: 0.0 }, 2.0, 40.0, 40.0).unwrap();
        let canvas = canvas_with_nodes(&[
            ("left", 0.0, 0.0, 20.0),
            ("middle", 40.0, 0.0, 20.0),
            ("right", 80.0, 0.0, 20.0),
        ]);
        let left = NodeId::new("left").unwrap();
        let selected =
            viewport.node_in_direction(&canvas, None, Some(&left), CanvasDirection::Right);
        assert_eq!(selected.map(NodeId::as_str), Some("middle"));
        assert_eq!(
            viewport.node_in_direction(&canvas, selected, Some(&left), CanvasDirection::Left),
            Some(&left)
        );

        let removed = NodeId::new("removed").unwrap();
        let from_focus = viewport.node_in_direction(
            &canvas,
            Some(&removed),
            Some(&left),
            CanvasDirection::Right,
        );
        assert_eq!(from_focus, selected);
        let from_viewport = viewport.node_in_direction(
            &canvas,
            Some(&removed),
            Some(&removed),
            CanvasDirection::Left,
        );
        assert_eq!(from_viewport, selected);
    }

    #[test]
    fn directional_navigation_includes_cone_edges_and_breaks_ties_by_node_id() {
        let viewport =
            CanvasViewport::new(Point { x: -50.0, y: -50.0 }, 1.0, 100.0, 100.0).unwrap();
        let canvas = canvas_with_nodes(&[
            ("z_edge", 6.0, 6.0, 8.0),
            ("a_edge", 6.0, -14.0, 8.0),
            ("just_outside", 5.0, 6.0, 8.0),
            ("same_center", -4.0, -4.0, 8.0),
        ]);
        let next = viewport.node_in_direction(&canvas, None, None, CanvasDirection::Right);
        assert_eq!(next.map(NodeId::as_str), Some("a_edge"));
    }

    #[test]
    fn viewport_rejects_invalid_inputs_and_unrepresentable_geometry() {
        let origin = Point { x: 0.0, y: 0.0 };
        for invalid in [0.0, -1.0, f64::INFINITY, f64::NAN] {
            assert!(CanvasViewport::new(origin, invalid, 80.0, 80.0).is_none());
            assert!(CanvasViewport::new(origin, 1.0, invalid, 80.0).is_none());
            assert!(CanvasViewport::new(origin, 1.0, 80.0, invalid).is_none());
        }
        assert!(
            CanvasViewport::new(
                Point {
                    x: f64::NAN,
                    y: 0.0
                },
                1.0,
                80.0,
                80.0
            )
            .is_none()
        );
        assert!(
            CanvasViewport::new(
                Point {
                    x: f64::MAX,
                    y: 0.0
                },
                1.0,
                80.0,
                80.0
            )
            .is_none()
        );

        let viewport = CanvasViewport::new(origin, 2.0, 80.0, 80.0).unwrap();
        let invalid = Point {
            x: f64::INFINITY,
            y: 0.0,
        };
        assert!(viewport.pan_by(invalid).is_none());
        assert!(viewport.zoom_at(invalid, 2.0).is_none());
        assert!(viewport.zoom_at(origin, f64::MIN_POSITIVE).is_none());
        assert!(
            viewport
                .canvas_to_screen(Point {
                    x: f64::MAX,
                    y: 0.0
                })
                .is_none()
        );
    }
}
