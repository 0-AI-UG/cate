use super::{Canvas, CanvasNode, CanvasRectChange, NodeId, Panel, PanelId, Rect, Side};
use crate::node_minimum;
use std::collections::BTreeMap;

const BORDER_TOLERANCE: f64 = 2.0;

impl Canvas {
    /// Nodes on the opposite edge with positive overlap along the border.
    /// The iteration order is stable by node ID.
    pub fn shared_border_neighbors<'a>(
        &'a self,
        primary: &'a NodeId,
        side: Side,
    ) -> impl Iterator<Item = (&'a NodeId, &'a CanvasNode)> {
        let source = self.nodes.get(primary).map(|node| node.rect);
        self.nodes.iter().filter(move |(id, node)| {
            if *id == primary {
                return false;
            }
            source.is_some_and(|source| {
                let (start, end) = shared_perpendicular(side, source);
                let (other_start, other_end) = shared_perpendicular(side, node.rect);
                (edge_coordinate(side, source) - edge_coordinate(opposite(side), node.rect)).abs()
                    <= BORDER_TOLERANCE
                    && start.max(other_start) < end.min(other_end)
            })
        })
    }

    pub fn shared_resize_is_current(
        &self,
        panels: &BTreeMap<PanelId, Panel>,
        primary: &NodeId,
        side: Side,
        neighbors: &[NodeId],
        changes: &[CanvasRectChange],
    ) -> bool {
        let Some(first) = changes.first() else {
            return false;
        };
        changes.len() > 1
            && first.node == *primary
            && self
                .shared_border_neighbors(primary, side)
                .map(|(id, _)| id)
                .eq(neighbors)
            && changes.iter().all(|change| {
                self.nodes.get(&change.node).is_some_and(|node| {
                    axis(side, node.rect) == axis(side, change.expected)
                        && node_minimum(panels, &node.dock) == change.minimum
                })
            })
    }

    pub(super) fn apply_shared_resize(&mut self, side: Side, changes: &[CanvasRectChange]) {
        for change in changes {
            let node = self
                .nodes
                .get_mut(&change.node)
                .expect("guarded resize member");
            if horizontal(side) {
                node.rect.x = change.replacement.x;
                node.rect.width = change.replacement.width;
            } else {
                node.rect.y = change.replacement.y;
                node.rect.height = change.replacement.height;
            }
        }
    }
}

pub(super) fn valid_shared_resize(
    primary: &NodeId,
    side: Side,
    neighbors: &[NodeId],
    changes: &[CanvasRectChange],
) -> bool {
    let Some((first, others)) = changes.split_first() else {
        return false;
    };
    if first.node != *primary
        || others.is_empty()
        || neighbors.contains(primary)
        || neighbors.windows(2).any(|pair| pair[0] >= pair[1])
        || others
            .iter()
            .any(|change| neighbors.binary_search(&change.node).is_err())
        || others.windows(2).any(|pair| pair[0].node >= pair[1].node)
    {
        return false;
    }
    let displacement =
        edge_coordinate(side, first.replacement) - edge_coordinate(side, first.expected);
    let movement_scale = axis_scale(side, first.expected).max(axis_scale(side, first.replacement));
    changes.iter().enumerate().all(|(index, change)| {
        let moving = if index == 0 { side } else { opposite(side) };
        let fixed = opposite(moving);
        let scale = movement_scale
            .max(axis_scale(side, change.expected))
            .max(axis_scale(side, change.replacement));
        change.expected.is_valid()
            && change.replacement.is_valid()
            && shared_perpendicular(side, change.expected)
                == shared_perpendicular(side, change.replacement)
            && close(
                edge_coordinate(fixed, change.expected),
                edge_coordinate(fixed, change.replacement),
                scale,
            )
            && close(
                edge_coordinate(moving, change.expected) + displacement,
                edge_coordinate(moving, change.replacement),
                scale,
            )
    })
}

fn horizontal(side: Side) -> bool {
    matches!(side, Side::Left | Side::Right)
}

fn axis(side: Side, rect: Rect) -> (f64, f64) {
    if horizontal(side) {
        (rect.x, rect.width)
    } else {
        (rect.y, rect.height)
    }
}

fn axis_scale(side: Side, rect: Rect) -> f64 {
    let (origin, extent) = axis(side, rect);
    origin.abs().max(extent)
}

fn shared_perpendicular(side: Side, rect: Rect) -> (f64, f64) {
    if horizontal(side) {
        (rect.y, rect.y + rect.height)
    } else {
        (rect.x, rect.x + rect.width)
    }
}

fn opposite(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
    }
}

fn edge_coordinate(side: Side, rect: Rect) -> f64 {
    match side {
        Side::Left => rect.x,
        Side::Right => rect.x + rect.width,
        Side::Top => rect.y,
        Side::Bottom => rect.y + rect.height,
    }
}

fn close(a: f64, b: f64, scale: f64) -> bool {
    a.is_finite()
        && b.is_finite()
        && (a - b).abs() <= f64::EPSILON * 8.0 * a.abs().max(b.abs()).max(scale).max(1.0)
}
