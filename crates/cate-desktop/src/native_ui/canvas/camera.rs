//! Legacy camera motion: the eased zoom of the zoom buttons and keys
//! (`animateZoomTo`), the glide of keyboard panning and node navigation
//! (`animateViewportTo`), and the inertia after a right-drag pan. Steps are
//! time-corrected to legacy's per-60 Hz-frame rates, so a skipped frame does
//! not slow a motion down.

use super::WorkspaceCanvas;
use cate_desktop::CanvasViewport;
use cate_model::Point;
use gpui_kit::Window;
use std::time::{Duration, Instant};

const FRAME_MS: f64 = 1000.0 / 60.0;
/// Legacy `ZOOM_EASE_PER_60HZ_FRAME`.
const ZOOM_EASE: f64 = 0.15;
/// Legacy `animateViewportTo`'s `EASE`.
const GLIDE_EASE: f64 = 0.18;
/// A zoom closer than this to its target snaps to it.
const ZOOM_SETTLED: f64 = 0.001;
/// A glide closer than this many screen points snaps to its target.
const GLIDE_SETTLED: f64 = 0.5;
/// Inertia velocity keeps this share per 60 Hz frame.
const INERTIA_DECAY: f64 = 0.95;
/// Inertia stops below this speed (points per frame) on both axes...
const INERTIA_STOP: f64 = 0.5;
/// ...or after this long.
const INERTIA_MAX: Duration = Duration::from_millis(500);
/// A release starts inertia above this speed (points per pointer move).
const INERTIA_MIN_SPEED: f64 = 2.0;
/// Only pointer moves this recent carry into the release.
const SAMPLE_WINDOW: Duration = Duration::from_millis(100);
/// Legacy keeps 5 moves and averages the newest 3.
const KEPT_SAMPLES: usize = 5;
const AVERAGED_SAMPLES: usize = 3;
/// A frame step never covers more than this (legacy clamps `dt` to 32 ms).
const MAX_STEP_MS: f64 = 32.0;
/// A motion whose first frame comes this late was never shown; the camera
/// may have been panned since, so it ends instead of overriding that.
const STALE_FIRST_FRAME_MS: f64 = 250.0;

/// The canvas camera: the canvas point at the scene's top-left and the zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Camera {
    pub origin: Point,
    pub zoom: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    /// Eases the zoom to `target`, keeping the canvas point under `anchor`
    /// (a scene point) in place.
    Zoom { target: f64, anchor: Point },
    /// Eases the origin to `target` at the current zoom.
    Glide { target: Point },
    /// Coasts at `velocity` screen points per 60 Hz frame, decaying.
    Inertia { velocity: Point, started: Instant },
}

/// A running camera motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CameraMotion {
    motion: Motion,
    last: Instant,
    /// The camera this motion last produced; one moved since by anything
    /// else (a wheel, a fit, a drag) ends the motion.
    produced: Option<Camera>,
}

impl CameraMotion {
    fn new(motion: Motion, now: Instant) -> Self {
        Self {
            motion,
            last: now,
            produced: None,
        }
    }

    /// Where a zoom motion is going, so repeated presses stack from there.
    pub fn zoom_target(&self) -> Option<f64> {
        match self.motion {
            Motion::Zoom { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Where a glide is going, so repeated pans stack from there.
    pub fn glide_target(&self) -> Option<Point> {
        match self.motion {
            Motion::Glide { target } => Some(target),
            _ => None,
        }
    }

    /// The camera `now`, and whether the motion keeps running.
    pub fn step(&mut self, camera: Camera, now: Instant) -> (Camera, bool) {
        if self.produced.is_some_and(|produced| produced != camera) {
            return (camera, false);
        }
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64() * 1000.0;
        if self.produced.is_none() && elapsed > STALE_FIRST_FRAME_MS {
            return (camera, false);
        }
        let frames = elapsed.min(MAX_STEP_MS) / FRAME_MS;
        self.last = now;
        let (next, running) = match &mut self.motion {
            Motion::Zoom { target, anchor } => {
                let diff = *target - camera.zoom;
                let zoom = if diff.abs() < ZOOM_SETTLED {
                    *target
                } else {
                    camera.zoom + diff * ease(ZOOM_EASE, frames)
                };
                let fixed = Point {
                    x: camera.origin.x + anchor.x / camera.zoom,
                    y: camera.origin.y + anchor.y / camera.zoom,
                };
                let next = Camera {
                    origin: Point {
                        x: fixed.x - anchor.x / zoom,
                        y: fixed.y - anchor.y / zoom,
                    },
                    zoom,
                };
                (next, zoom != *target)
            }
            Motion::Glide { target } => {
                let dx = target.x - camera.origin.x;
                let dy = target.y - camera.origin.y;
                if (dx * camera.zoom).abs() < GLIDE_SETTLED
                    && (dy * camera.zoom).abs() < GLIDE_SETTLED
                {
                    (
                        Camera {
                            origin: *target,
                            zoom: camera.zoom,
                        },
                        false,
                    )
                } else {
                    let share = ease(GLIDE_EASE, frames);
                    let origin = Point {
                        x: camera.origin.x + dx * share,
                        y: camera.origin.y + dy * share,
                    };
                    (
                        Camera {
                            origin,
                            zoom: camera.zoom,
                        },
                        true,
                    )
                }
            }
            Motion::Inertia { velocity, started } => {
                let factor = INERTIA_DECAY.powf(frames);
                velocity.x *= factor;
                velocity.y *= factor;
                if (velocity.x.abs() < INERTIA_STOP && velocity.y.abs() < INERTIA_STOP)
                    || now.saturating_duration_since(*started) > INERTIA_MAX
                {
                    (camera, false)
                } else {
                    // The content follows the drag: the origin moves against it.
                    let origin = Point {
                        x: camera.origin.x - velocity.x * frames / camera.zoom,
                        y: camera.origin.y - velocity.y * frames / camera.zoom,
                    };
                    (
                        Camera {
                            origin,
                            zoom: camera.zoom,
                        },
                        true,
                    )
                }
            }
        };
        self.produced = Some(next);
        (next, running)
    }
}

/// The share of the remaining distance a per-frame `rate` covers in
/// `frames` 60 Hz frames.
fn ease(rate: f64, frames: f64) -> f64 {
    1.0 - (1.0 - rate).powf(frames.max(0.0))
}

/// The newest pointer moves of a right-drag pan, for its inertia.
#[derive(Clone, Debug, Default)]
pub(super) struct PanSamples {
    last: Option<Point>,
    moves: Vec<(Point, Instant)>,
}

impl PanSamples {
    /// The pointer is at `position` (window points) at `at`.
    pub fn record(&mut self, position: Point, at: Instant) {
        if let Some(last) = self.last.replace(position) {
            if self.moves.len() == KEPT_SAMPLES {
                self.moves.remove(0);
            }
            let delta = Point {
                x: position.x - last.x,
                y: position.y - last.y,
            };
            self.moves.push((delta, at));
        }
    }

    /// The inertia a release at `now` starts, like legacy: the average of
    /// the newest moves made in the last 100 ms, when at least two were and
    /// they were fast enough.
    pub fn release(&mut self, now: Instant) -> Option<CameraMotion> {
        let moves = std::mem::take(self).moves;
        let recent: Vec<Point> = moves
            .iter()
            .rev()
            .take(AVERAGED_SAMPLES)
            .filter(|(_, at)| now.saturating_duration_since(*at) < SAMPLE_WINDOW)
            .map(|(delta, _)| *delta)
            .collect();
        if recent.len() < 2 {
            return None;
        }
        let count = recent.len() as f64;
        let velocity = Point {
            x: recent.iter().map(|delta| delta.x).sum::<f64>() / count,
            y: recent.iter().map(|delta| delta.y).sum::<f64>() / count,
        };
        (velocity.x.hypot(velocity.y) > INERTIA_MIN_SPEED).then(|| {
            CameraMotion::new(
                Motion::Inertia {
                    velocity,
                    started: now,
                },
                now,
            )
        })
    }
}

impl WorkspaceCanvas {
    /// Eases the zoom to `zoom` around the scene centre.
    pub(super) fn animate_zoom(&mut self, zoom: f64, window: &Window) {
        let (width, height) = self.scene_dimensions(window);
        self.dock_state.camera = Some(CameraMotion::new(
            Motion::Zoom {
                target: zoom.clamp(super::MIN_ZOOM, super::MAX_ZOOM),
                anchor: Point {
                    x: width / 2.0,
                    y: height / 2.0,
                },
            },
            Instant::now(),
        ));
    }

    /// The zoom a zoom key or button changes: a running zoom's target.
    pub(super) fn zoom_basis(&self) -> f64 {
        self.dock_state
            .camera
            .and_then(|motion| motion.zoom_target())
            .unwrap_or(self.zoom)
    }

    /// Glides the camera to `origin` at the current zoom.
    pub(super) fn glide_to(&mut self, origin: Point) {
        self.dock_state.camera = Some(CameraMotion::new(
            Motion::Glide { target: origin },
            Instant::now(),
        ));
    }

    /// Where the camera is going: a running glide's target.
    pub(super) fn glide_basis(&self) -> Point {
        self.dock_state
            .camera
            .and_then(|motion| motion.glide_target())
            .unwrap_or(self.origin)
    }

    /// Ends any camera motion, as a new gesture takes the camera.
    pub(super) fn stop_camera(&mut self) {
        self.dock_state.camera = None;
        self.dock_state.pan_samples = PanSamples::default();
    }

    /// Advances a running motion as the canvas draws.
    pub(super) fn step_camera(&mut self, window: &Window) {
        let Some(mut motion) = self.dock_state.camera.take() else {
            return;
        };
        if self.gesture_active() {
            return;
        }
        let (next, running) = motion.step(
            Camera {
                origin: self.origin,
                zoom: self.zoom,
            },
            Instant::now(),
        );
        let (width, height) = self.scene_dimensions(window);
        if CanvasViewport::new(next.origin, next.zoom, width, height).is_none() {
            return;
        }
        self.origin = next.origin;
        self.zoom = next.zoom;
        if running {
            self.dock_state.camera = Some(motion);
            window.request_animation_frame();
        }
    }
}

#[cfg(test)]
#[path = "camera/phase2_canvas_performance.rs"]
mod phase2_canvas_performance;

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: Point = Point { x: 0.0, y: 0.0 };

    fn run(mut motion: CameraMotion, mut camera: Camera, start: Instant) -> (Camera, usize) {
        let mut frames = 0;
        loop {
            frames += 1;
            let (next, running) =
                motion.step(camera, start + Duration::from_millis(16 * frames as u64));
            camera = next;
            if !running || frames > 1000 {
                return (camera, frames);
            }
        }
    }

    #[test]
    fn a_zoom_eases_to_its_target_around_the_anchor() {
        let start = Instant::now();
        let anchor = Point { x: 400.0, y: 300.0 };
        let motion = CameraMotion::new(
            Motion::Zoom {
                target: 2.0,
                anchor,
            },
            start,
        );
        let camera = Camera {
            origin: ORIGIN,
            zoom: 1.0,
        };
        let (first, _) = motion
            .clone()
            .step(camera, start + Duration::from_millis(16));
        // One 60 Hz frame covers legacy's 15%.
        assert!((first.zoom - 1.15).abs() < 0.01, "{first:?}");
        let (end, frames) = run(motion, camera, start);
        assert_eq!(end.zoom, 2.0);
        // Legacy settles a doubling in roughly half a second.
        assert!((20..60).contains(&frames), "{frames}");
        // The canvas point under the anchor stays put.
        for camera in [first, end] {
            let fixed = (
                camera.origin.x + anchor.x / camera.zoom,
                camera.origin.y + anchor.y / camera.zoom,
            );
            assert!((fixed.0 - 400.0).abs() < 1e-9 && (fixed.1 - 300.0).abs() < 1e-9);
        }
    }

    #[test]
    fn the_native_camera_zoom_and_scene_geometry_double_together() {
        use super::super::scene_rect;
        use cate_model::Rect;

        let width = 1000.0;
        let height = 800.0;
        let center = Point {
            x: width / 2.0,
            y: height / 2.0,
        };
        let rect = Rect {
            x: center.x,
            y: center.y,
            width: 100.0,
            height: 60.0,
        };
        let initial = Camera {
            origin: ORIGIN,
            zoom: 1.0,
        };
        let project = |camera: Camera| {
            let viewport = CanvasViewport::new(camera.origin, camera.zoom, width, height).unwrap();
            scene_rect(viewport, rect, width, height).unwrap()
        };
        assert_eq!(project(initial), rect);
        let now = Instant::now();
        let (zoomed, _) = run(
            CameraMotion::new(
                Motion::Zoom {
                    target: 2.0,
                    anchor: center,
                },
                now,
            ),
            initial,
            now,
        );
        assert_eq!(zoomed.zoom, 2.0);
        assert_eq!(
            project(zoomed),
            Rect {
                width: 200.0,
                height: 120.0,
                ..rect
            }
        );
    }

    #[test]
    fn animated_camera_zoom_projects_every_frame_and_stops_at_the_final_geometry() {
        use super::super::scene_rect;
        use cate_model::Rect;

        let start = Instant::now();
        let anchor = Point { x: 180.0, y: 100.0 };
        let mut motion = CameraMotion::new(
            Motion::Zoom {
                target: 0.5,
                anchor,
            },
            start,
        );
        let mut camera = Camera {
            origin: ORIGIN,
            zoom: 1.0,
        };
        let node = Rect {
            x: 100.0,
            y: 40.0,
            width: 300.0,
            height: 200.0,
        };
        let project = |camera: Camera| {
            let view = CanvasViewport::new(camera.origin, camera.zoom, 500.0, 300.0).unwrap();
            scene_rect(view, node, 500.0, 300.0).unwrap()
        };
        assert_eq!(project(camera), node);
        let mut previous = node;
        let mut settled = false;
        for frame in 1..=60 {
            let running;
            (camera, running) = motion.step(camera, start + Duration::from_millis(frame * 16));
            let rect = project(camera);
            assert!(rect.x > previous.x && rect.y > previous.y);
            assert!(rect.width < previous.width && rect.height < previous.height);
            assert!((rect.width - 300.0 * camera.zoom).abs() < 1e-8);
            assert!((rect.height - 200.0 * camera.zoom).abs() < 1e-8);
            assert_eq!(running, camera.zoom != 0.5);
            if !running {
                settled = true;
                break;
            }
            previous = rect;
        }
        assert!(settled, "the native zoom did not reach its final frame");
        let rect = project(camera);
        assert!((rect.x - 140.0).abs() < 1e-8 && (rect.y - 70.0).abs() < 1e-8);
        assert!((rect.width - 150.0).abs() < 1e-8 && (rect.height - 100.0).abs() < 1e-8);
        assert_eq!(
            motion.step(camera, start + Duration::from_secs(2)),
            (camera, false)
        );
    }

    #[test]
    fn moving_one_native_camera_preserves_the_other_projection_of_shared_nodes() {
        use cate_model::{Canvas, CanvasNode, Dock, DockId, NodeId, PanelId, Rect};
        use std::collections::BTreeMap;

        let near = NodeId::new("near-node").unwrap();
        let edge = NodeId::new("edge-node").unwrap();
        let mut canvas = Canvas::default();
        for (id, x) in [(&near, 500.0), (&edge, 1370.0)] {
            canvas.nodes.insert(
                id.clone(),
                CanvasNode {
                    creation: 0,
                    rect: Rect {
                        x,
                        y: 400.0,
                        width: 200.0,
                        height: 100.0,
                    },
                    dock: Dock::Stack {
                        id: DockId::new(format!("{}-stack", id.as_str())).unwrap(),
                        panels: vec![PanelId::new(format!("{}-panel", id.as_str())).unwrap()],
                    },
                },
            );
        }
        let original = canvas.clone();
        let initial = Camera {
            origin: Point { x: -40.0, y: 20.0 },
            zoom: 0.5,
        };
        let project = |camera: Camera| {
            let viewport = CanvasViewport::new(camera.origin, camera.zoom, 800.0, 600.0).unwrap();
            viewport
                .projected_node_rects(&canvas, |_| None)
                .map(|(id, _, rect)| {
                    (
                        id.clone(),
                        viewport
                            .canvas_to_screen(Point {
                                x: rect.x,
                                y: rect.y,
                            })
                            .unwrap(),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let watcher = initial;
        let stationary = project(watcher);
        assert_eq!(stationary[&near], Point { x: 270.0, y: 190.0 });
        assert_eq!(stationary[&edge], Point { x: 705.0, y: 190.0 });

        let center = Point { x: 400.0, y: 300.0 };
        let start = Instant::now();
        let (zoomed, _) = run(
            CameraMotion::new(
                Motion::Zoom {
                    target: 0.8,
                    anchor: center,
                },
                start,
            ),
            initial,
            start,
        );
        assert_eq!(zoomed.zoom, 0.8);
        assert!(!project(zoomed).contains_key(&edge));
        assert_eq!(project(watcher), stationary);

        let (panned, _) = run(
            CameraMotion::new(
                Motion::Glide {
                    target: Point { x: 305.0, y: 280.0 },
                },
                start,
            ),
            zoomed,
            start,
        );
        assert!((project(panned)[&near].x - 156.0).abs() < 1e-9);
        assert!((project(panned)[&near].y - 96.0).abs() < 1e-9);
        let (reset, _) = run(
            CameraMotion::new(
                Motion::Zoom {
                    target: 0.5,
                    anchor: center,
                },
                start,
            ),
            panned,
            start,
        );
        assert_eq!(reset.zoom, watcher.zoom);
        assert_ne!(project(reset), stationary);
        assert_eq!(project(watcher), stationary);
        assert_eq!(canvas, original);
    }

    #[test]
    fn a_skipped_frame_moves_as_far_as_two_frames() {
        let start = Instant::now();
        let camera = Camera {
            origin: ORIGIN,
            zoom: 1.0,
        };
        let target = Point { x: 100.0, y: 0.0 };
        let mut once = CameraMotion::new(Motion::Glide { target }, start);
        let (two, _) = once.step(camera, start + Duration::from_millis(30));
        let mut twice = CameraMotion::new(Motion::Glide { target }, start);
        let (one, _) = twice.step(camera, start + Duration::from_millis(15));
        let (one, _) = twice.step(one, start + Duration::from_millis(30));
        assert!(
            (two.origin.x - one.origin.x).abs() < 1e-6,
            "{two:?} {one:?}"
        );
        let frames = 30.0 / FRAME_MS;
        assert!((one.origin.x - 100.0 * (1.0 - 0.82f64.powf(frames))).abs() < 1e-6);
    }

    #[test]
    fn a_glide_snaps_to_its_target_and_ends() {
        let start = Instant::now();
        let target = Point {
            x: -300.0,
            y: 120.0,
        };
        let motion = CameraMotion::new(Motion::Glide { target }, start);
        let (end, _) = run(
            motion,
            Camera {
                origin: ORIGIN,
                zoom: 0.5,
            },
            start,
        );
        assert_eq!(end.origin, target);
        assert_eq!(end.zoom, 0.5);
    }

    #[test]
    fn another_camera_move_ends_the_motion() {
        let start = Instant::now();
        let mut motion = CameraMotion::new(
            Motion::Glide {
                target: Point { x: 500.0, y: 0.0 },
            },
            start,
        );
        let camera = Camera {
            origin: ORIGIN,
            zoom: 1.0,
        };
        let (next, running) = motion.step(camera, start + Duration::from_millis(16));
        assert!(running);
        let moved = Camera {
            origin: Point {
                x: next.origin.x + 40.0,
                y: 0.0,
            },
            ..next
        };
        assert_eq!(
            motion.step(moved, start + Duration::from_millis(32)),
            (moved, false)
        );
    }

    #[test]
    #[ignore = "gap: canvas-delayed-motion-overrides-fresh-pan"]
    fn a_delayed_first_camera_frame_cannot_override_a_new_pan_after_idle() {
        let start = Instant::now();
        let mut pending = CameraMotion::new(
            Motion::Glide {
                target: Point { x: 500.0, y: 120.0 },
            },
            start,
        );
        let zero = Point { x: 0.0, y: 0.0 };
        let initial = CanvasViewport::new(zero, 1.0, 1000.0, 800.0).unwrap();
        let delta = Point { x: -4.0, y: -2.0 };
        let first = initial.pan_by(delta).unwrap();
        assert_eq!(first.canvas_to_screen(zero), Some(delta));
        let fresh = first.pan_by(delta).unwrap();
        assert_eq!(
            fresh.canvas_to_screen(zero),
            Some(Point { x: -8.0, y: -4.0 })
        );

        let camera = Camera {
            origin: fresh.screen_to_canvas(zero).unwrap(),
            zoom: 1.0,
        };
        assert_eq!(
            pending.step(camera, start + Duration::from_secs(1)),
            (camera, false)
        );
    }

    #[test]
    fn a_fast_release_coasts_against_the_drag_and_stops_within_half_a_second() {
        let start = Instant::now();
        let mut samples = PanSamples::default();
        for index in 0..6 {
            samples.record(
                Point {
                    x: 12.0 * index as f64,
                    y: -4.0 * index as f64,
                },
                start + Duration::from_millis(8 * index),
            );
        }
        let release = start + Duration::from_millis(40);
        let motion = samples.release(release).expect("a fast drag coasts");
        let camera = Camera {
            origin: ORIGIN,
            zoom: 2.0,
        };
        let (end, frames) = run(motion, camera, release);
        // Content follows the drag (right and up), so the origin moves left
        // and down, in canvas units at the zoom.
        assert!(end.origin.x < -20.0 && end.origin.y > 5.0, "{end:?}");
        assert!(frames <= 500 / 16 + 1, "{frames}");
        assert!(
            samples.release(release).is_none(),
            "a release takes the moves"
        );
    }

    #[test]
    fn a_slow_or_stale_release_does_not_coast() {
        let start = Instant::now();
        let mut slow = PanSamples::default();
        for index in 0..4 {
            let step = index as f64;
            slow.record(
                Point { x: step, y: step },
                start + Duration::from_millis(index),
            );
        }
        assert!(slow.release(start + Duration::from_millis(5)).is_none());
        let mut stale = PanSamples::default();
        for index in 0..4 {
            let step = 30.0 * index as f64;
            stale.record(
                Point { x: step, y: 0.0 },
                start + Duration::from_millis(index),
            );
        }
        assert!(stale.release(start + Duration::from_millis(250)).is_none());
        let mut single = PanSamples::default();
        single.record(ORIGIN, start);
        single.record(Point { x: 30.0, y: 0.0 }, start);
        assert!(single.release(start).is_none());
    }
}
