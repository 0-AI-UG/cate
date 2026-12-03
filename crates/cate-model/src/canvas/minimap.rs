use crate::{Point, Rect};

/// Space kept around the world inside the map, in map points.
const PADDING: f64 = 10.0;
/// Canvas units kept around the content and the viewport.
const MARGIN: f64 = 100.0;

/// The minimap's mapping between canvas units and map points. The world is
/// the union of the nodes and the visible viewport, with a margin, scaled to
/// fit the map. Ported from the legacy Minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Minimap {
    origin: Point,
    scale: f64,
}

impl Minimap {
    /// `None` without nodes or with a degenerate map.
    pub fn new(
        nodes: impl IntoIterator<Item = Rect>,
        viewport: Rect,
        width: f64,
        height: f64,
    ) -> Option<Self> {
        let content = nodes.into_iter().reduce(union)?;
        let world = union(content, viewport);
        let (left, top) = (world.x - MARGIN, world.y - MARGIN);
        let (world_width, world_height) = (world.width + 2.0 * MARGIN, world.height + 2.0 * MARGIN);
        let scale =
            ((width - 2.0 * PADDING) / world_width).min((height - 2.0 * PADDING) / world_height);
        (scale.is_finite() && scale > 0.0).then_some(Self {
            origin: Point { x: left, y: top },
            scale,
        })
    }

    /// A canvas rectangle in map points; nodes stay at least two points wide.
    pub fn to_map(self, rect: Rect) -> Rect {
        Rect {
            x: PADDING + (rect.x - self.origin.x) * self.scale,
            y: PADDING + (rect.y - self.origin.y) * self.scale,
            width: (rect.width * self.scale).max(2.0),
            height: (rect.height * self.scale).max(2.0),
        }
    }

    /// The canvas point under a map point.
    pub fn to_canvas(self, point: Point) -> Point {
        Point {
            x: (point.x - PADDING) / self.scale + self.origin.x,
            y: (point.y - PADDING) / self.scale + self.origin.y,
        }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn world_fits_the_map_and_round_trips() {
        let map = Minimap::new(
            [rect(0.0, 0.0, 400.0, 200.0), rect(600.0, 0.0, 200.0, 200.0)],
            rect(0.0, 0.0, 800.0, 400.0),
            172.0,
            84.0,
        )
        .unwrap();
        // World 1000 x 600 with margins; height-limited: 64 / 600.
        assert!((map.scale - 64.0 / 600.0).abs() < 1e-12);
        let corner = map.to_map(rect(0.0, 0.0, 10.0, 10.0));
        let back = map.to_canvas(Point {
            x: corner.x,
            y: corner.y,
        });
        assert!(back.x.abs() < 1e-9 && back.y.abs() < 1e-9);
        // The whole world stays inside the map.
        let far = map.to_map(rect(800.0, 400.0, 0.0, 0.0));
        assert!(far.x <= 172.0 && far.y <= 84.0);
        assert_eq!(map.to_map(rect(0.0, 0.0, 1.0, 1.0)).width, 2.0);
    }

    #[test]
    fn an_empty_canvas_has_no_map() {
        assert!(Minimap::new([], rect(0.0, 0.0, 10.0, 10.0), 172.0, 84.0).is_none());
        assert!(
            Minimap::new(
                [rect(0.0, 0.0, 1.0, 1.0)],
                rect(0.0, 0.0, 1.0, 1.0),
                10.0,
                10.0
            )
            .is_none()
        );
    }

    #[test]
    fn content_bounds_include_disjoint_rectangles_across_the_origin() {
        let nodes = [rect(0.0, 0.0, 10.0, 10.0), rect(20.0, -5.0, 5.0, 5.0)];
        assert_eq!(
            nodes.into_iter().reduce(union),
            Some(rect(0.0, -5.0, 25.0, 15.0))
        );
        assert!(Minimap::new([], rect(0.0, 0.0, 10.0, 10.0), 172.0, 84.0).is_none());
    }
}
