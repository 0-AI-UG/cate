//! A new node fades in and scales up from 85%. A node whose panels were
//! closed keeps its content while it fades and shrinks to 90%. Moved nodes
//! leave at once.

use crate::native_ui::{
    files::FilesPane, review_session::ReviewScreens, terminal_session::TerminalPanes,
};
use cate_model::{Canvas, CanvasId, CanvasNode, Dock, Document, NodeId, PanelId, Rect};
use gpui_kit::{AnyView, Entity};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

const FADE: Duration = Duration::from_millis(150);
const TRANSFORM: Duration = Duration::from_millis(200);
const ENTER_SCALE: f64 = 0.85;
const EXIT_SCALE: f64 = 0.9;

/// What the panels showed before some of them closed.
pub(super) struct Held {
    pub document: Arc<Document>,
    pub terminals: TerminalPanes,
    pub review: Arc<ReviewScreens>,
    pub files_views: BTreeMap<PanelId, (AnyView, bool)>,
    pub files_sidebars: BTreeMap<PanelId, Entity<FilesPane>>,
}

/// An exiting node as drawn now.
pub(super) struct Exit {
    pub id: NodeId,
    pub node: CanvasNode,
    /// Canvas rectangle, already scaled about its centre.
    pub rect: Rect,
    pub opacity: f32,
    pub held: Option<Arc<Held>>,
}

struct Leaving {
    id: NodeId,
    node: CanvasNode,
    started: Instant,
    held: Option<Arc<Held>>,
}

#[derive(Default)]
pub(super) struct NodeMotion {
    canvas: Option<CanvasId>,
    known: BTreeMap<NodeId, CanvasNode>,
    entering: BTreeMap<NodeId, Instant>,
    exiting: Vec<Leaving>,
    /// For the nodes the next `observe` finds gone.
    held: Option<Arc<Held>>,
}

impl NodeMotion {
    /// Keeps what closing panels showed, until `observe` sees their nodes
    /// gone. The first kept since then has the most.
    pub fn hold(&mut self, held: impl FnOnce() -> Held) {
        self.held.get_or_insert_with(|| Arc::new(held()));
    }

    /// Notes the shown canvas's nodes at `now`. Nodes seen first with their
    /// canvas do not animate.
    pub fn observe(
        &mut self,
        id: Option<&CanvasId>,
        canvas: Option<&Canvas>,
        document: &Document,
        now: Instant,
    ) {
        let current = canvas
            .map(|canvas| canvas.nodes.clone())
            .unwrap_or_default();
        let held = self.held.take();
        if self.canvas.as_ref() != id {
            *self = Self {
                canvas: id.cloned(),
                known: current,
                ..Self::default()
            };
            return;
        }
        for node in current.keys() {
            if !self.known.contains_key(node) {
                self.entering.insert(node.clone(), now);
            }
        }
        for (node, record) in &self.known {
            let closed = panels(&record.dock)
                .iter()
                .all(|panel| !document.panels.contains_key(panel));
            if !current.contains_key(node) && closed {
                self.exiting.push(Leaving {
                    id: node.clone(),
                    node: record.clone(),
                    started: now,
                    held: held.clone(),
                });
            }
        }
        self.known = current;
        self.entering
            .retain(|_, started| now.saturating_duration_since(*started) < TRANSFORM);
        self.exiting
            .retain(|leaving| now.saturating_duration_since(leaving.started) < TRANSFORM);
    }

    /// How opaque `node` draws now: below 1 while it fades in.
    pub fn opacity(&self, node: &NodeId, now: Instant) -> f32 {
        self.entering.get(node).map_or(1.0, |started| {
            ease_out(progress(*started, now, FADE)) as f32
        })
    }

    /// Bounds of the visible frame. The mounted dock keeps its layout size.
    pub fn frame(&self, node: &NodeId, rect: Rect, now: Instant) -> Rect {
        self.entering.get(node).map_or(rect, |started| {
            let grow = overshoot(progress(*started, now, TRANSFORM));
            centered_scale(rect, ENTER_SCALE + (1.0 - ENTER_SCALE) * grow)
        })
    }

    /// The closed nodes still leaving.
    pub fn exits(&self, now: Instant) -> Vec<Exit> {
        self.exiting
            .iter()
            .map(|leaving| {
                let fade = ease_out(progress(leaving.started, now, FADE));
                let shrink = overshoot(progress(leaving.started, now, TRANSFORM));
                let scale = 1.0 - (1.0 - EXIT_SCALE) * shrink;
                Exit {
                    id: leaving.id.clone(),
                    node: leaving.node.clone(),
                    rect: centered_scale(leaving.node.rect, scale),
                    opacity: (1.0 - fade) as f32,
                    held: leaving.held.clone(),
                }
            })
            .collect()
    }

    /// True while a node still animates.
    pub fn running(&self) -> bool {
        !self.entering.is_empty() || !self.exiting.is_empty()
    }
}

fn centered_scale(rect: Rect, scale: f64) -> Rect {
    let width = rect.width * scale;
    let height = rect.height * scale;
    Rect {
        x: rect.x + (rect.width - width) / 2.0,
        y: rect.y + (rect.height - height) / 2.0,
        width,
        height,
    }
}

fn panels(dock: &Dock) -> Vec<PanelId> {
    match dock {
        Dock::Stack { panels, .. } => panels.clone(),
        Dock::Split { children, .. } => children.iter().flat_map(panels).collect(),
    }
}

fn progress(started: Instant, now: Instant, length: Duration) -> f64 {
    (now.saturating_duration_since(started).as_secs_f64() / length.as_secs_f64()).clamp(0.0, 1.0)
}

/// CSS `ease-out`.
fn ease_out(t: f64) -> f64 {
    cubic_bezier(0.0, 0.0, 0.58, 1.0, t)
}

/// Legacy's `cubic-bezier(0.34, 1.56, 0.64, 1)` transform curve.
fn overshoot(t: f64) -> f64 {
    cubic_bezier(0.34, 1.56, 0.64, 1.0, t)
}

/// A CSS cubic Bézier timing function at time `t`.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let axis = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // Solve x(s) = t by bisection; x is monotonic for x1, x2 in [0, 1].
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (low + high) / 2.0;
        if axis(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    axis(y1, y2, (low + high) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{DockId, Panel, PanelKind};

    fn rect() -> Rect {
        Rect {
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 100.0,
        }
    }

    fn document(panels: &[&str]) -> Document {
        let mut document = Document::default();
        for id in panels {
            document.panels.insert(
                PanelId::new(*id).unwrap(),
                Panel {
                    kind: PanelKind::Terminal,
                    title: "Terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
            );
        }
        document
    }

    fn canvas(nodes: &[(&str, &str)]) -> Canvas {
        let mut canvas = Canvas::default();
        for (node, panel) in nodes {
            canvas.nodes.insert(
                NodeId::new(*node).unwrap(),
                CanvasNode {
                    creation: 0,
                    rect: rect(),
                    dock: Dock::Stack {
                        id: DockId::new(format!("{node}-stack")).unwrap(),
                        panels: vec![PanelId::new(*panel).unwrap()],
                    },
                },
            );
        }
        canvas
    }

    #[test]
    fn a_new_node_fades_and_scales_about_its_center() {
        let id = CanvasId::new("canvas").unwrap();
        let start = Instant::now();
        let mut motion = NodeMotion::default();
        motion.observe(
            Some(&id),
            Some(&canvas(&[("a", "p")])),
            &document(&["p"]),
            start,
        );
        assert!(
            !motion.running(),
            "a canvas's first nodes are already there"
        );
        let both = canvas(&[("a", "p"), ("b", "q")]);
        motion.observe(Some(&id), Some(&both), &document(&["p", "q"]), start);
        let b = NodeId::new("b").unwrap();
        assert_eq!(motion.opacity(&b, start), 0.0);
        assert_eq!(
            motion.frame(&b, rect(), start),
            Rect {
                x: 115.0,
                y: 107.5,
                width: 170.0,
                height: 85.0,
            }
        );
        let half = motion.opacity(&b, start + Duration::from_millis(75));
        assert!(half > 0.5 && half < 1.0, "ease-out is past halfway: {half}");
        assert_eq!(motion.opacity(&b, start + FADE), 1.0);
        assert_eq!(motion.opacity(&NodeId::new("a").unwrap(), start), 1.0);
        motion.observe(Some(&id), Some(&both), &document(&["p", "q"]), start + FADE);
        assert!(motion.running(), "the transform outlasts the fade");
        assert!(motion.frame(&b, rect(), start + FADE).width > rect().width);
        motion.observe(
            Some(&id),
            Some(&both),
            &document(&["p", "q"]),
            start + TRANSFORM,
        );
        assert!(!motion.running());
        assert_eq!(motion.frame(&b, rect(), start + TRANSFORM), rect());
    }

    #[test]
    fn a_closed_node_leaves_a_shrinking_frame_and_a_moved_one_does_not() {
        let id = CanvasId::new("canvas").unwrap();
        let start = Instant::now();
        let mut motion = NodeMotion::default();
        let both = canvas(&[("a", "p"), ("b", "q")]);
        motion.observe(Some(&id), Some(&both), &document(&["p", "q"]), start);
        // `a`'s panel moved into `b`'s dock: no frame.
        motion.observe(
            Some(&id),
            Some(&canvas(&[("b", "q")])),
            &document(&["p", "q"]),
            start,
        );
        assert!(motion.exits(start).is_empty());
        // `b` closed: its frame fades and shrinks to 90%.
        motion.observe(Some(&id), Some(&canvas(&[])), &document(&["p"]), start);
        let [first] = &motion.exits(start)[..] else {
            panic!("one leaving frame");
        };
        assert_eq!((first.rect, first.opacity), (rect(), 1.0));
        let [end] = &motion.exits(start + TRANSFORM)[..] else {
            panic!("one leaving frame");
        };
        assert!(end.opacity == 0.0 && (end.rect.width - 180.0).abs() < 1e-6);
        assert!((end.rect.x + end.rect.width / 2.0 - 200.0).abs() < 1e-6);
        motion.observe(
            Some(&id),
            Some(&canvas(&[])),
            &document(&["p"]),
            start + TRANSFORM,
        );
        assert!(!motion.running());
    }

    #[test]
    fn the_newly_shown_canvas_projects_its_frames_without_previous_canvas_animations() {
        use super::super::scene_rect;
        use cate_desktop::CanvasViewport;
        use cate_model::Point;

        let primary = CanvasId::new("primary").unwrap();
        let other = CanvasId::new("other").unwrap();
        let primary_nodes = canvas(&[("primary-node", "primary-terminal")]);
        let new_primary_nodes = canvas(&[("added-node", "added-terminal")]);
        let other_nodes = canvas(&[("other-node", "other-terminal")]);
        let primary_viewport =
            CanvasViewport::new(Point { x: 50.0, y: 30.0 }, 3.0, 1200.0, 800.0).unwrap();
        let other_viewport =
            CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1200.0, 800.0).unwrap();
        let start = Instant::now();
        let mut motion = NodeMotion::default();
        motion.observe(
            Some(&primary),
            Some(&primary_nodes),
            &document(&["primary-terminal", "other-terminal"]),
            start,
        );
        let live_panels = document(&["added-terminal", "other-terminal"]);
        motion.observe(
            Some(&primary),
            Some(&new_primary_nodes),
            &live_panels,
            start,
        );
        assert_eq!(motion.exits(start).len(), 1);
        assert_eq!(
            motion.opacity(&NodeId::new("added-node").unwrap(), start),
            0.0
        );
        assert!(motion.running());

        for (id, nodes, viewport, node, expected) in [
            (&other, &other_nodes, other_viewport, "other-node", rect()),
            (
                &primary,
                &new_primary_nodes,
                primary_viewport,
                "added-node",
                Rect {
                    x: 150.0,
                    y: 210.0,
                    width: 600.0,
                    height: 300.0,
                },
            ),
        ] {
            motion.observe(Some(id), Some(nodes), &live_panels, start);
            assert!(motion.exits(start).is_empty());
            assert!(!motion.running());
            let frames: Vec<_> = viewport
                .projected_node_rects(nodes, |_| None)
                .filter_map(|(id, _, rect)| {
                    scene_rect(viewport, rect, 1200.0, 800.0)
                        .map(|frame| (id.as_str(), frame, motion.opacity(id, start)))
                })
                .collect();
            assert_eq!(frames, [(node, expected, 1.0)]);
        }
    }

    #[test]
    fn the_exit_curve_overshoots_like_legacy() {
        assert!((overshoot(0.0)).abs() < 1e-9 && (overshoot(1.0) - 1.0).abs() < 1e-9);
        assert!(overshoot(0.6) > 1.0, "{}", overshoot(0.6));
        assert!((ease_out(0.5) - 0.69).abs() < 0.02, "{}", ease_out(0.5));
    }
}
