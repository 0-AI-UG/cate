//! The canvas camera and everything that moves it. A move goes to a `Shot`,
//! which does not depend on the scene's size, so a move asked for while
//! another runs, or while the canvas is not on screen, still means the same
//! when it lands. The person's own gestures set the camera, which ends a move.
//!
//! A move is a critically damped spring over the centre and the logarithm of
//! the zoom, so both travel and arrive together. It keeps its velocity when
//! its target changes, and is stepped by the elapsed time, so a skipped frame
//! does not slow it down.

use super::{WorkspaceCanvas, window_dock::size_of};
use cate_desktop::CanvasViewport;
use cate_model::{CanvasId, Point, Rect};
use gpui_kit::Window;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const FRAME_MS: f64 = 1000.0 / 60.0;
/// Of the spring, per second: a move settles in about a third of a second.
const FREQUENCY: f64 = 32.0;
/// A move lands when it is this close to its target (screen points)...
const SETTLED: f64 = 0.5;
/// ...and this slow (screen points per second).
const SETTLED_SPEED: f64 = 20.0;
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
/// A wheel zoom closes this share of the rest per 60 Hz frame (legacy
/// `zoomEaseForElapsed`)...
const ZOOM_EASE: f64 = 0.15;
/// ...and lands within this of its target.
const ZOOM_SETTLED: f64 = 0.001;
/// A step never covers more than this: after a stall a move goes on instead
/// of jumping to its end.
const MAX_STEP_MS: f64 = 34.0;

/// The canvas camera: the canvas point at the scene's top-left and the zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Camera {
    pub origin: Point,
    pub zoom: f64,
}

/// Where a scene of any size looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shot {
    /// The canvas point in the middle of the scene.
    pub center: Point,
    pub zoom: f64,
}

impl Camera {
    fn shot(self, (width, height): (f64, f64)) -> Shot {
        Shot {
            center: Point {
                x: self.origin.x + width / 2.0 / self.zoom,
                y: self.origin.y + height / 2.0 / self.zoom,
            },
            zoom: self.zoom,
        }
    }
}

impl Shot {
    fn camera(self, (width, height): (f64, f64)) -> Camera {
        Camera {
            origin: Point {
                x: self.center.x - width / 2.0 / self.zoom,
                y: self.center.y - height / 2.0 / self.zoom,
            },
            zoom: self.zoom,
        }
    }
}

/// A camera to come back to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Place {
    /// Where a move was heading.
    Shot(Shot),
    /// The camera as it was, which needs no scene size.
    Camera(Camera),
}

impl Place {
    pub fn zoom(self) -> f64 {
        match self {
            Self::Shot(shot) => shot.zoom,
            Self::Camera(camera) => camera.zoom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Move {
        target: Shot,
        /// Canvas units and logarithm of the zoom, per second.
        velocity: [f64; 3],
        /// The canvas was not on screen: it lands as the canvas shows.
        hidden: bool,
    },
    /// A wheel or pinch zoom easing towards `target`, holding the canvas
    /// point under `anchor` (scene points).
    Zoom { target: f64, anchor: Point },
    /// Coasts at `velocity` screen points per 60 Hz frame, decaying.
    Inertia { velocity: Point, started: Instant },
}

/// A running camera motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CameraMotion {
    motion: Motion,
    last: Instant,
}

impl CameraMotion {
    fn new(motion: Motion, now: Instant) -> Self {
        Self { motion, last: now }
    }

    fn towards(target: Shot, now: Instant) -> Self {
        let motion = Motion::Move {
            target,
            velocity: [0.0; 3],
            hidden: false,
        };
        Self::new(motion, now)
    }

    /// The camera `now` in a scene of `size`, and whether the motion keeps
    /// running.
    pub fn step(&mut self, camera: Camera, size: (f64, f64), now: Instant) -> (Camera, bool) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64() * 1000.0;
        let elapsed = elapsed.min(MAX_STEP_MS);
        self.last = now;
        match &mut self.motion {
            Motion::Move {
                target, velocity, ..
            } => {
                let shot = camera.shot(size);
                let seconds = elapsed / 1000.0;
                let [x, y, zoom] = velocity;
                let next = Shot {
                    center: Point {
                        x: spring(shot.center.x, x, target.center.x, seconds),
                        y: spring(shot.center.y, y, target.center.y, seconds),
                    },
                    zoom: spring(shot.zoom.ln(), zoom, target.zoom.ln(), seconds).exp(),
                };
                if settled(next, *velocity, *target, size) {
                    (target.camera(size), false)
                } else {
                    (next.camera(size), true)
                }
            }
            Motion::Zoom { target, anchor } => {
                let ease = 1.0 - (1.0 - ZOOM_EASE).powf(elapsed / FRAME_MS);
                let rest = *target - camera.zoom;
                let landed = rest.abs() < ZOOM_SETTLED;
                let zoom = if landed {
                    *target
                } else {
                    camera.zoom + rest * ease
                };
                let origin = Point {
                    x: camera.origin.x + anchor.x / camera.zoom - anchor.x / zoom,
                    y: camera.origin.y + anchor.y / camera.zoom - anchor.y / zoom,
                };
                (Camera { origin, zoom }, !landed)
            }
            Motion::Inertia { velocity, started } => {
                let frames = elapsed / FRAME_MS;
                let factor = INERTIA_DECAY.powf(frames);
                velocity.x *= factor;
                velocity.y *= factor;
                if (velocity.x.abs() < INERTIA_STOP && velocity.y.abs() < INERTIA_STOP)
                    || now.saturating_duration_since(*started) > INERTIA_MAX
                {
                    return (camera, false);
                }
                // The content follows the drag: the origin moves against it.
                let origin = Point {
                    x: camera.origin.x - velocity.x * frames / camera.zoom,
                    y: camera.origin.y - velocity.y * frames / camera.zoom,
                };
                (Camera { origin, ..camera }, true)
            }
        }
    }
}

/// One axis of the critically damped spring, `seconds` later.
fn spring(position: f64, velocity: &mut f64, target: f64, seconds: f64) -> f64 {
    let decay = (-FREQUENCY * seconds).exp();
    let offset = position - target;
    let pull = *velocity + FREQUENCY * offset;
    *velocity = (*velocity - FREQUENCY * pull * seconds) * decay;
    target + (offset + pull * seconds) * decay
}

/// Close enough to `target`, and slow enough, to land on it.
fn settled(shot: Shot, velocity: [f64; 3], target: Shot, (width, height): (f64, f64)) -> bool {
    let span = width.max(height).max(1.0);
    let [x, y, zoom] = velocity;
    let off = [
        (shot.center.x - target.center.x) * target.zoom,
        (shot.center.y - target.center.y) * target.zoom,
        (shot.zoom.ln() - target.zoom.ln()) * span,
    ];
    let speed = [x * target.zoom, y * target.zoom, zoom * span];
    off.iter().all(|off| off.abs() < SETTLED)
        && speed.iter().all(|speed| speed.abs() < SETTLED_SPEED)
}

pub(super) fn center_of(rect: Rect) -> Point {
    Point {
        x: rect.x + rect.width / 2.0,
        y: rect.y + rect.height / 2.0,
    }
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
    /// Whether the shown canvas is painted, so the person would see a move.
    fn on_screen(&self) -> bool {
        self.scene_painted() && self.dock_state.drawn_canvas == self.canvas
    }

    fn scene_painted(&self) -> bool {
        let (width, height) = size_of(self.dock_state.scene.get());
        width > 0.0 && height > 0.0
    }

    fn camera(&self) -> Camera {
        Camera {
            origin: self.origin,
            zoom: self.zoom,
        }
    }

    /// Where each canvas this view showed was last looked at, as `[x, y,
    /// zoom]`. A camera still moving has no place yet.
    pub(in crate::native_ui) fn camera_places(&self) -> BTreeMap<CanvasId, [f64; 3]> {
        let place = |camera: Camera| [camera.origin.x, camera.origin.y, camera.zoom];
        let mut places: BTreeMap<_, _> = self
            .dock_state
            .cameras
            .iter()
            .filter_map(|(canvas, kept)| match kept {
                Place::Camera(camera) => Some((canvas.clone(), place(*camera))),
                Place::Shot(_) => None,
            })
            .collect();
        if let Some(canvas) = &self.canvas {
            if self.fitted && self.dock_state.camera.is_none() {
                places.insert(canvas.clone(), place(self.camera()));
            } else {
                places.remove(canvas);
            }
        }
        places
    }

    /// Takes up the places of an earlier view, before the canvas shows.
    pub(in crate::native_ui) fn restore_cameras(&mut self, places: BTreeMap<CanvasId, [f64; 3]>) {
        for (canvas, [x, y, zoom]) in places {
            if x.is_finite() && y.is_finite() && zoom.is_finite() && zoom > 0.0 {
                let camera = Camera {
                    origin: Point { x, y },
                    zoom,
                };
                self.dock_state
                    .cameras
                    .insert(canvas.clone(), Place::Camera(camera));
                // The view may show this canvas already.
                if self.canvas.as_ref() == Some(&canvas) {
                    self.return_at_once(Place::Camera(camera));
                }
            }
        }
    }

    /// Where the camera is heading: the target of a running move, else where
    /// it is.
    pub(super) fn heading(&self, window: &Window) -> Shot {
        match self.here() {
            Place::Shot(shot) => shot,
            Place::Camera(camera) => camera.shot(self.scene_dimensions(window)),
        }
    }

    /// The heading as the scene would show it.
    pub(super) fn heading_viewport(&self, window: &Window) -> Option<CanvasViewport> {
        let size = self.scene_dimensions(window);
        let camera = self.heading(window).camera(size);
        CanvasViewport::new(camera.origin, camera.zoom, size.0, size.1)
    }

    /// The heading, to come back to.
    pub(super) fn here(&self) -> Place {
        match self.dock_state.camera.map(|motion| motion.motion) {
            Some(Motion::Move { target, .. }) => Place::Shot(target),
            _ => Place::Camera(self.camera()),
        }
    }

    /// Moves the camera to `center` and `zoom`; what is missing keeps its
    /// heading. A running move bends towards the new target.
    pub(super) fn move_camera(
        &mut self,
        center: Option<Point>,
        zoom: Option<f64>,
        window: &Window,
    ) {
        let from = self.heading(window);
        let target = Shot {
            center: center.unwrap_or(from.center),
            zoom: zoom
                .unwrap_or(from.zoom)
                .clamp(super::MIN_ZOOM, super::MAX_ZOOM),
        };
        self.head_for(target);
    }

    fn head_for(&mut self, target: Shot) {
        let on_screen = self.on_screen();
        let camera = &mut self.dock_state.camera;
        let mut next = CameraMotion::towards(target, Instant::now());
        if let Some(CameraMotion {
            motion: Motion::Move { velocity, .. },
            last,
        }) = *camera
        {
            next.last = last;
            next.motion = Motion::Move {
                target,
                velocity,
                hidden: false,
            };
        }
        if let Motion::Move { hidden, .. } = &mut next.motion {
            *hidden = !on_screen;
        }
        *camera = Some(next);
        self.fitted = true;
    }

    /// Sets the camera, as a gesture does; this ends a running move.
    pub(super) fn set_camera(&mut self, origin: Point, zoom: f64) {
        self.dock_state.camera = None;
        self.origin = origin;
        self.zoom = zoom;
        self.fitted = true;
    }

    /// The zoom a running wheel zoom is heading for, else the zoom now, so
    /// quick notches add up.
    pub(super) fn zoom_heading(&self) -> f64 {
        match self.dock_state.camera.map(|motion| motion.motion) {
            Some(Motion::Zoom { target, .. }) => target,
            _ => self.zoom,
        }
    }

    /// Eases the zoom to `target` around `anchor`, as a wheel or pinch does.
    pub(super) fn zoom_smoothly(&mut self, target: f64, anchor: Point) {
        let now = Instant::now();
        let mut next = CameraMotion::new(Motion::Zoom { target, anchor }, now);
        if let Some(CameraMotion {
            motion: Motion::Zoom { .. },
            last,
        }) = self.dock_state.camera
        {
            next.last = last;
        }
        self.dock_state.camera = Some(next);
        self.fitted = true;
    }

    /// Goes back to `place` in one move.
    pub(super) fn go_back(&mut self, place: Place) {
        match place {
            Place::Camera(camera) if self.on_screen() => {
                self.head_for(camera.shot(size_of(self.dock_state.scene.get())));
            }
            Place::Shot(shot) => self.head_for(shot),
            Place::Camera(_) => self.return_at_once(place),
        }
    }

    /// Is back at `place` with the next frame.
    pub(super) fn return_at_once(&mut self, place: Place) {
        match place {
            Place::Camera(camera) => self.set_camera(camera.origin, camera.zoom),
            Place::Shot(shot) => {
                self.head_for(shot);
                self.land();
            }
        }
    }

    /// The next frame draws a running move at its target.
    pub(super) fn land(&mut self) {
        if let Some(CameraMotion {
            motion: Motion::Move { hidden, .. },
            ..
        }) = &mut self.dock_state.camera
        {
            *hidden = true;
        }
    }

    /// Ends any camera motion, as a new gesture takes the camera.
    pub(super) fn stop_camera(&mut self) {
        self.dock_state.camera = None;
        self.dock_state.pan_samples = PanSamples::default();
    }

    /// Advances a running motion as the canvas draws.
    pub(super) fn step_camera(&mut self, window: &Window) {
        let on_screen = self.on_screen();
        self.dock_state.drawn_canvas = self.canvas.clone();
        if !on_screen {
            self.land();
        }
        let Some(mut motion) = self.dock_state.camera.take() else {
            return;
        };
        if self.gesture_active() {
            return;
        }
        let size = self.scene_dimensions(window);
        let (next, running) = match motion.motion {
            // Until the scene is painted its size is an estimate.
            Motion::Move {
                target,
                hidden: true,
                ..
            } => (target.camera(size), !on_screen),
            Motion::Inertia { .. } | Motion::Zoom { .. } if !on_screen => return,
            _ => motion.step(self.camera(), size, Instant::now()),
        };
        if CanvasViewport::new(next.origin, next.zoom, size.0, size.1).is_none() {
            return;
        }
        self.origin = next.origin;
        self.zoom = next.zoom;
        if running {
            self.dock_state.camera = Some(motion);
            if self.scene_painted() {
                let redraw = self.node_views.redraw();
                window.on_next_frame(move |_, cx| redraw.update(cx, |_, cx| cx.notify()));
            }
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

    const SIZE: (f64, f64) = (1000.0, 800.0);

    fn run(motion: CameraMotion, camera: Camera, start: Instant) -> (Camera, usize) {
        run_in(SIZE, motion, camera, start)
    }

    fn run_in(
        size: (f64, f64),
        mut motion: CameraMotion,
        mut camera: Camera,
        start: Instant,
    ) -> (Camera, usize) {
        let mut frames = 0;
        loop {
            frames += 1;
            let (next, running) = motion.step(
                camera,
                size,
                start + Duration::from_millis(16 * frames as u64),
            );
            camera = next;
            if !running || frames > 1000 {
                return (camera, frames);
            }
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
            CameraMotion::towards(Shot { center, zoom: 2.0 }, now),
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

        let start = Instant::now();
        let towards = |camera: Camera, change: fn(&mut Shot)| {
            let mut shot = camera.shot((800.0, 600.0));
            change(&mut shot);
            let motion = CameraMotion::towards(shot, start);
            run_in((800.0, 600.0), motion, camera, start).0
        };
        let zoomed = towards(initial, |shot| shot.zoom = 0.8);
        assert_eq!(zoomed.zoom, 0.8);
        assert!(!project(zoomed).contains_key(&edge));
        assert_eq!(project(watcher), stationary);

        // The origin goes to 305, 280.
        let panned = towards(zoomed, |shot| shot.center = Point { x: 805.0, y: 655.0 });
        assert!((project(panned)[&near].x - 156.0).abs() < 1e-9);
        assert!((project(panned)[&near].y - 96.0).abs() < 1e-9);
        let reset = towards(panned, |shot| shot.zoom = 0.5);
        assert_eq!(reset.zoom, watcher.zoom);
        assert_ne!(project(reset), stationary);
        assert_eq!(project(watcher), stationary);
        assert_eq!(canvas, original);
    }

    /// Frames of 16 ms after `start` towards `target`.
    fn frames(
        motion: &mut CameraMotion,
        mut camera: Camera,
        start: Instant,
        frames: std::ops::RangeInclusive<u64>,
    ) -> Camera {
        for frame in frames {
            (camera, _) = motion.step(camera, SIZE, start + Duration::from_millis(16 * frame));
        }
        camera
    }

    fn at(x: f64, zoom: f64) -> Camera {
        let center = Point { x, y: 0.0 };
        Shot { center, zoom }.camera(SIZE)
    }

    #[test]
    fn a_wheel_zoom_eases_to_its_target_around_the_pointer() {
        let start = Instant::now();
        let anchor = Point { x: 300.0, y: 200.0 };
        let mut motion = CameraMotion::new(
            Motion::Zoom {
                target: 2.0,
                anchor,
            },
            start,
        );
        let camera = at(0.0, 1.0);
        let held = camera.origin.x + anchor.x;
        let (first, running) = motion.step(
            camera,
            (800.0, 600.0),
            start + Duration::from_secs_f64(FRAME_MS / 1000.0),
        );
        assert!(running);
        assert!((first.zoom - 1.15).abs() < 1e-4);
        assert!((first.origin.x + anchor.x / first.zoom - held).abs() < 1e-9);
        let (end, _) = run(motion, first, start + Duration::from_millis(20));
        assert_eq!(end.zoom, 2.0);
        assert!((end.origin.x + anchor.x / 2.0 - held).abs() < 1e-9);
    }

    #[test]
    fn a_move_pans_and_zooms_together_and_lands_on_its_target() {
        let start = Instant::now();
        let target = Shot {
            center: Point { x: 400.0, y: 300.0 },
            zoom: 0.3,
        };
        let mut motion = CameraMotion::towards(target, start);
        let under_way = frames(&mut motion, at(0.0, 1.0), start, 1..=6).shot(SIZE);
        let panned = under_way.center.x / 400.0;
        let zoomed = under_way.zoom.ln() / 0.3_f64.ln();
        assert!(0.1 < panned && panned < 0.9, "{under_way:?}");
        assert!((panned - zoomed).abs() < 1e-9, "{under_way:?}");
        assert!((under_way.center.y / 300.0 - zoomed).abs() < 1e-9);
        let (end, frames) = run(CameraMotion::towards(target, start), at(0.0, 1.0), start);
        assert_eq!(end, target.camera(SIZE));
        assert!((10..30).contains(&frames), "{frames}");
    }

    #[test]
    fn a_move_starts_softly_and_never_overshoots() {
        let start = Instant::now();
        let target = at(100.0, 1.0).shot(SIZE);
        let mut motion = CameraMotion::towards(target, start);
        let mut camera = at(0.0, 1.0);
        let mut last = 0.0;
        for frame in 1..=30 {
            camera = frames(&mut motion, camera, start, frame..=frame);
            let x = camera.shot(SIZE).center.x;
            assert!(x >= last && x <= 100.0, "{frame}: {x}");
            assert!(frame > 1 || (x > 0.0 && x < 12.0), "{x}");
            last = x;
        }
        assert_eq!(last, 100.0);
    }

    #[test]
    fn a_skipped_frame_moves_as_far_as_two_frames() {
        let start = Instant::now();
        let target = at(100.0, 2.0).shot(SIZE);
        let after = |steps: &[u64]| {
            let mut motion = CameraMotion::towards(target, start);
            steps.iter().fold(at(0.0, 1.0), |camera, step| {
                let now = start + Duration::from_millis(*step);
                motion.step(camera, SIZE, now).0
            })
        };
        let (once, twice) = (after(&[30]).shot(SIZE), after(&[15, 30]).shot(SIZE));
        assert!((once.center.x - twice.center.x).abs() < 1e-9);
        assert!((once.zoom - twice.zoom).abs() < 1e-9);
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
