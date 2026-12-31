use super::{CanvasViewport, ResizeEdge, snap::grid_coordinate};
use cate_model::{
    Axis, Canvas, CanvasNode, Document, NodeId, PanelSize, Point, Rect, Side, node_minimum,
};

/// A captured cardinal edge and the nodes that meet it on the opposite side.
#[derive(Debug, Clone)]
pub struct SharedBorderResize {
    side: Side,
    members: Vec<SharedResizeMember>,
}

#[derive(Debug, Clone)]
pub struct SharedResizeMember {
    pub node: NodeId,
    pub rect: Rect,
    pub minimum: PanelSize,
    pub edge: ResizeEdge,
}

impl SharedBorderResize {
    pub fn new(
        document: &Document,
        canvas: &Canvas,
        primary: &NodeId,
        edge: ResizeEdge,
    ) -> Option<Self> {
        let (side, opposite) = match edge {
            ResizeEdge::Left => (Side::Left, ResizeEdge::Right),
            ResizeEdge::Right => (Side::Right, ResizeEdge::Left),
            ResizeEdge::Top => (Side::Top, ResizeEdge::Bottom),
            ResizeEdge::Bottom => (Side::Bottom, ResizeEdge::Top),
            _ => return None,
        };
        let node = canvas.nodes.get(primary)?;
        let member = |id: &NodeId, node: &CanvasNode, edge| SharedResizeMember {
            node: id.clone(),
            rect: node.rect,
            minimum: node_minimum(&document.panels, &node.dock),
            edge,
        };
        let mut members = vec![member(primary, node, edge)];
        members.extend(
            canvas
                .shared_border_neighbors(primary, side)
                .map(|(id, other)| member(id, other, opposite)),
        );
        (members.len() > 1).then_some(Self { side, members })
    }

    /// The dragged node first, followed by neighbors in node ID order.
    pub fn members(&self) -> &[SharedResizeMember] {
        &self.members
    }

    /// The resize without the neighbors `left_out` names; `None` when the
    /// dragged node is all that is left.
    pub fn without(mut self, left_out: impl Fn(&NodeId) -> bool) -> Option<Self> {
        let primary = self.members[0].node.clone();
        self.members
            .retain(|member| member.node == primary || !left_out(&member.node));
        (self.members.len() > 1).then_some(self)
    }

    pub fn side(&self) -> Side {
        self.side
    }

    pub fn matches(&self, document: &Document, canvas: &Canvas) -> bool {
        let primary = &self.members[0];
        let Some(node) = canvas.nodes.get(&primary.node) else {
            return false;
        };
        let affected_axis = |rect: Rect| match self.side {
            Side::Left | Side::Right => (rect.x, rect.width),
            Side::Top | Side::Bottom => (rect.y, rect.height),
        };
        std::iter::once((&primary.node, node))
            .chain(canvas.shared_border_neighbors(&primary.node, self.side))
            .map(|(id, node)| {
                (
                    id,
                    affected_axis(node.rect),
                    node_minimum(&document.panels, &node.dock),
                )
            })
            .eq(self
                .members
                .iter()
                .map(|member| (&member.node, affected_axis(member.rect), member.minimum)))
    }
}

impl CanvasViewport {
    /// Apply one movement to both sides of the border. The returned rectangles
    /// follow the captured member order.
    pub fn resize_shared_border(
        self,
        resize: &SharedBorderResize,
        screen_delta: Point,
        snap: bool,
    ) -> Option<Vec<Rect>> {
        let (axis, primary_leading) = match resize.side {
            Side::Left => (Axis::Horizontal, true),
            Side::Right => (Axis::Horizontal, false),
            Side::Top => (Axis::Vertical, true),
            Side::Bottom => (Axis::Vertical, false),
        };
        let mut delta = match axis {
            Axis::Horizontal => screen_delta.x,
            Axis::Vertical => screen_delta.y,
        } / self.zoom;
        let primary = &resize.members[0];
        if snap {
            let boundary = edge_coordinate(axis, primary_leading, primary.rect);
            delta = grid_coordinate(boundary + delta) - boundary;
        }
        if !delta.is_finite() {
            return None;
        }

        let primary_capacity = shrink_capacity(axis, primary);
        let neighbor_capacity = resize.members[1..]
            .iter()
            .map(|member| shrink_capacity(axis, member))
            .fold(f64::INFINITY, f64::min);
        let (lower, upper) = if primary_leading {
            (-neighbor_capacity, primary_capacity)
        } else {
            (-primary_capacity, neighbor_capacity)
        };
        let delta = delta.clamp(lower, upper);
        resize
            .members
            .iter()
            .enumerate()
            .map(|(index, member)| {
                let leading = if index == 0 {
                    primary_leading
                } else {
                    !primary_leading
                };
                move_edge(axis, leading, member.rect, delta)
            })
            .collect()
    }
}

fn edge_coordinate(axis: Axis, leading: bool, rect: Rect) -> f64 {
    match (axis, leading) {
        (Axis::Horizontal, true) => rect.x,
        (Axis::Horizontal, false) => rect.x + rect.width,
        (Axis::Vertical, true) => rect.y,
        (Axis::Vertical, false) => rect.y + rect.height,
    }
}

fn shrink_capacity(axis: Axis, member: &SharedResizeMember) -> f64 {
    // An undersized restored node has no capacity to shrink.
    let (extent, minimum) = match axis {
        Axis::Horizontal => (member.rect.width, member.minimum.width),
        Axis::Vertical => (member.rect.height, member.minimum.height),
    };
    (extent - minimum).max(0.0)
}

fn move_edge(axis: Axis, leading: bool, mut rect: Rect, delta: f64) -> Option<Rect> {
    let (origin, extent) = match axis {
        Axis::Horizontal => (&mut rect.x, &mut rect.width),
        Axis::Vertical => (&mut rect.y, &mut rect.height),
    };
    if leading {
        *origin += delta;
        *extent -= delta;
    } else {
        *extent += delta;
    }
    rect.is_valid().then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{Dock, DockId};

    fn node(id: &str, x: f64, y: f64, width: f64, height: f64) -> (NodeId, CanvasNode) {
        (
            NodeId::new(id).unwrap(),
            CanvasNode {
                creation: 0,
                rect: Rect {
                    x,
                    y,
                    width,
                    height,
                },
                dock: Dock::Stack {
                    id: DockId::new(id).unwrap(),
                    panels: vec![],
                },
            },
        )
    }

    fn viewport() -> CanvasViewport {
        CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 800.0, 600.0).unwrap()
    }

    #[test]
    fn opposite_edges_match_within_tolerance_and_require_positive_overlap() {
        let canvas = Canvas {
            nodes: [
                node("a", 0.0, 0.0, 100.0, 100.0),
                node("b", 101.0, 50.0, 100.0, 100.0),
                node("c", 100.0, 100.0, 100.0, 100.0),
                node("d", 0.0, 100.0, 100.0, 50.0),
                node("far", 102.5, 0.0, 100.0, 100.0),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let document = Document::default();
        let primary = NodeId::new("a").unwrap();
        let right =
            SharedBorderResize::new(&document, &canvas, &primary, ResizeEdge::Right).unwrap();
        assert_eq!(right.members.len(), 2);
        assert_eq!(right.members[1].node.as_str(), "b");
        assert!(matches!(right.members[1].edge, ResizeEdge::Left));
        let bottom =
            SharedBorderResize::new(&document, &canvas, &primary, ResizeEdge::Bottom).unwrap();
        assert_eq!(bottom.members.len(), 2);
        assert_eq!(bottom.members[1].node.as_str(), "d");
        assert!(matches!(bottom.members[1].edge, ResizeEdge::Top));
        assert!(
            SharedBorderResize::new(&document, &canvas, &primary, ResizeEdge::BottomRight)
                .is_none()
        );
        assert!(
            SharedBorderResize::new(
                &document,
                &canvas,
                &NodeId::new("missing").unwrap(),
                ResizeEdge::Left
            )
            .is_none()
        );
    }

    #[test]
    fn the_tightest_member_limits_everyone_to_one_delta() {
        let canvas = Canvas {
            nodes: [
                node("primary", 0.0, 0.0, 420.0, 440.0),
                node("z", 420.0, 220.0, 360.0, 220.0),
                node("a", 422.0, 0.0, 371.0, 220.0),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let resize = SharedBorderResize::new(
            &Document::default(),
            &canvas,
            &NodeId::new("primary").unwrap(),
            ResizeEdge::Right,
        )
        .unwrap();
        assert_eq!(
            resize
                .members
                .iter()
                .map(|member| member.node.as_str())
                .collect::<Vec<_>>(),
            ["primary", "a", "z"]
        );
        let expanded = viewport()
            .resize_shared_border(&resize, Point { x: 200.0, y: 51.0 }, true)
            .unwrap();
        assert_eq!(
            expanded,
            [
                Rect {
                    width: 460.0,
                    ..resize.members[0].rect
                },
                Rect {
                    x: 462.0,
                    width: 331.0,
                    ..resize.members[1].rect
                },
                Rect {
                    x: 460.0,
                    width: 320.0,
                    ..resize.members[2].rect
                },
            ]
        );
        let shrunk = viewport()
            .resize_shared_border(&resize, Point { x: -320.0, y: 0.0 }, false)
            .unwrap();
        assert_eq!(shrunk[0].width, 320.0);
        assert_eq!(shrunk[1].x, 322.0);
        assert_eq!(shrunk[2].x, 320.0);
    }

    #[test]
    fn snapping_preserves_existing_gap_and_allows_an_undersized_neighbor_to_grow() {
        let canvas = Canvas {
            nodes: [
                node("main", 0.0, 3.0, 340.0, 290.0),
                node("neighbor", 30.0, 294.0, 320.0, 200.0),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let primary = NodeId::new("main").unwrap();
        let document = Document::default();
        let resize =
            SharedBorderResize::new(&document, &canvas, &primary, ResizeEdge::Bottom).unwrap();
        let blocked = viewport()
            .resize_shared_border(&resize, Point { x: 0.0, y: 14.0 }, true)
            .unwrap();
        assert_eq!(
            blocked,
            resize
                .members
                .iter()
                .map(|member| member.rect)
                .collect::<Vec<_>>()
        );
        let expanded = viewport()
            .resize_shared_border(&resize, Point { x: 0.0, y: -14.0 }, true)
            .unwrap();
        assert_eq!(expanded[0].y + expanded[0].height, 280.0);
        assert_eq!(expanded[1].y, 281.0);
        assert_eq!(expanded[1].height, 213.0);

        let mut changed = canvas.clone();
        changed
            .nodes
            .get_mut(&NodeId::new("neighbor").unwrap())
            .unwrap()
            .rect
            .width += 1.0;
        assert!(resize.matches(&document, &canvas));
        assert!(resize.matches(&document, &changed));
        changed
            .nodes
            .get_mut(&NodeId::new("neighbor").unwrap())
            .unwrap()
            .rect
            .y += 1.0;
        assert!(!resize.matches(&document, &changed));
    }

    #[test]
    fn a_leading_border_grows_toward_a_neighbor_and_keeps_the_outer_edges_fixed() {
        let canvas = Canvas {
            nodes: [
                node("main", 371.0, 0.0, 420.0, 220.0),
                node("neighbor", 0.0, 0.0, 370.0, 220.0),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let resize = SharedBorderResize::new(
            &Document::default(),
            &canvas,
            &NodeId::new("main").unwrap(),
            ResizeEdge::Left,
        )
        .unwrap();
        let expanded = viewport()
            .resize_shared_border(&resize, Point { x: -200.0, y: 0.0 }, true)
            .unwrap();
        assert_eq!(expanded[0].x, 321.0);
        assert_eq!(expanded[0].x + expanded[0].width, 791.0);
        assert_eq!(expanded[1].x, 0.0);
        assert_eq!(expanded[1].width, 320.0);
    }
}
