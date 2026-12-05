//! Legacy `useVisibleNodeIds` holds the mounted node set while the camera
//! moves and reconciles it 120 ms after the last pan or zoom frame, so a
//! node that leaves the mount margin mid-gesture keeps its terminal screen
//! and Browser page until the camera settles. Nodes entering the margin
//! mount at once here: the client caps terminal screens and serves
//! on-screen nodes first, so legacy's deferred mounting is not needed.

use super::CanvasViewport;
use cate_model::{CanvasId, NodeId};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

/// Legacy `visibleNodes.ts` settle delay.
const MOUNT_SETTLE: Duration = Duration::from_millis(120);

/// One canvas view's mounted nodes over time.
#[derive(Debug, Default)]
pub struct MountLinger {
    canvas: Option<CanvasId>,
    viewport: Option<CanvasViewport>,
    published: BTreeSet<NodeId>,
    settles_at: Option<Instant>,
}

impl MountLinger {
    /// Notes the nodes `mounted` would keep for `viewport` at `now` and
    /// returns the ones that left that set but stay mounted until the camera
    /// settles. Switching canvases drops every lingering node.
    pub fn observe<'a>(
        &mut self,
        canvas: Option<&CanvasId>,
        viewport: CanvasViewport,
        mounted: impl IntoIterator<Item = &'a NodeId>,
        now: Instant,
    ) -> BTreeSet<NodeId> {
        let mounted: BTreeSet<NodeId> = mounted.into_iter().cloned().collect();
        if self.canvas.as_ref() != canvas {
            *self = Self {
                canvas: canvas.cloned(),
                viewport: Some(viewport),
                published: mounted,
                settles_at: None,
            };
            return BTreeSet::new();
        }
        if self.viewport.is_some_and(|previous| previous != viewport) {
            self.settles_at = Some(now + MOUNT_SETTLE);
        }
        self.viewport = Some(viewport);
        let lingering = match self.settles_at {
            Some(at) if now < at => self.published.difference(&mounted).cloned().collect(),
            _ => {
                self.settles_at = None;
                BTreeSet::new()
            }
        };
        self.published = mounted.union(&lingering).cloned().collect();
        lingering
    }

    /// When the lingering nodes unmount, while any linger.
    pub fn settles_at(&self) -> Option<Instant> {
        self.settles_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::Point;

    fn at(x: f64) -> CanvasViewport {
        CanvasViewport::new(Point { x, y: 0.0 }, 1.0, 100.0, 100.0).unwrap()
    }

    fn ids(names: &[&str]) -> Vec<NodeId> {
        names
            .iter()
            .map(|name| NodeId::new(*name).unwrap())
            .collect()
    }

    #[test]
    fn a_node_leaving_the_margin_mid_pan_stays_mounted_until_the_camera_settles() {
        let canvas = CanvasId::new("canvas").unwrap();
        let start = Instant::now();
        let mut linger = MountLinger::default();
        assert!(
            linger
                .observe(Some(&canvas), at(0.0), &ids(&["a", "b"]), start)
                .is_empty()
        );

        let mid = start + Duration::from_millis(16);
        let lingering = linger.observe(Some(&canvas), at(50.0), &ids(&["b", "c"]), mid);
        assert_eq!(lingering, ids(&["a"]).into_iter().collect());
        assert_eq!(linger.settles_at(), Some(mid + MOUNT_SETTLE));

        // Still panning: the settle moves with every camera frame.
        let later = mid + Duration::from_millis(100);
        let lingering = linger.observe(Some(&canvas), at(60.0), &ids(&["c"]), later);
        assert_eq!(lingering, ids(&["a", "b"]).into_iter().collect());

        // A still camera within the window keeps them.
        let still = later + MOUNT_SETTLE - Duration::from_millis(1);
        let lingering = linger.observe(Some(&canvas), at(60.0), &ids(&["c"]), still);
        assert_eq!(lingering, ids(&["a", "b"]).into_iter().collect());

        let settled = later + MOUNT_SETTLE;
        assert!(
            linger
                .observe(Some(&canvas), at(60.0), &ids(&["c"]), settled)
                .is_empty()
        );
        assert_eq!(linger.settles_at(), None);
    }

    #[test]
    fn a_node_returning_before_the_settle_is_mounted_rather_than_lingering() {
        let canvas = CanvasId::new("canvas").unwrap();
        let start = Instant::now();
        let mut linger = MountLinger::default();
        linger.observe(Some(&canvas), at(0.0), &ids(&["a"]), start);
        let back = start + Duration::from_millis(30);
        linger.observe(Some(&canvas), at(50.0), &[], back);
        assert!(
            linger
                .observe(Some(&canvas), at(0.0), &ids(&["a"]), back)
                .is_empty()
        );
    }

    #[test]
    fn an_unmoved_camera_unmounts_at_once_and_a_canvas_switch_drops_lingering_nodes() {
        let canvas = CanvasId::new("canvas").unwrap();
        let other = CanvasId::new("other").unwrap();
        let start = Instant::now();
        let mut linger = MountLinger::default();
        linger.observe(Some(&canvas), at(0.0), &ids(&["a"]), start);
        // A node leaving without a camera move (closed, deselected) goes.
        assert!(
            linger
                .observe(Some(&canvas), at(0.0), &[], start)
                .is_empty()
        );

        linger.observe(Some(&canvas), at(0.0), &ids(&["a"]), start);
        let moved = start + Duration::from_millis(10);
        assert!(
            !linger
                .observe(Some(&canvas), at(50.0), &[], moved)
                .is_empty()
        );
        assert!(
            linger
                .observe(Some(&other), at(50.0), &[], moved)
                .is_empty()
        );
        assert_eq!(linger.settles_at(), None);
    }
}
