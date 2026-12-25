//! The canvas wheel, ported from legacy `useCanvasInteraction.handleWheel`:
//! Command/Control zooms anywhere; a scroll over the focused panel's content
//! scrolls that panel; elsewhere (empty canvas or an unfocused panel) a
//! mouse wheel zooms at the pointer with the Select tool, and a trackpad
//! scroll (or any scroll with the Hand tool) pans. A trackpad pinch zooms
//! at the pinch point anywhere, as Chromium delivers it to legacy as a
//! Control-wheel.

use super::{MAX_ZOOM, MIN_ZOOM, WorkspaceCanvas, tools::CanvasTool};
use cate_model::Point;
use gpui_kit::{
    AnyElement, Context, DispatchPhase, HitboxBehavior, PinchEvent, ScrollEvent, Window, canvas,
    prelude::*, px,
};

/// One mouse-wheel notch scales the zoom by this fraction (legacy
/// `MOUSE_WHEEL_ZOOM_FACTOR`).
const MOUSE_WHEEL_ZOOM_FACTOR: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
enum WheelIntent {
    /// The focused panel under the pointer scrolls its own content.
    Panel,
    Pan,
    Zoom,
}

/// Legacy `handleWheel` order: explicit zoom first, then the focused
/// panel, then the tool decides between zoom (mouse wheel) and pan.
fn wheel_intent(
    explicit_zoom: bool,
    over_focused_panel: bool,
    mouse_wheel: bool,
    tool: CanvasTool,
) -> WheelIntent {
    if explicit_zoom {
        WheelIntent::Zoom
    } else if over_focused_panel {
        WheelIntent::Panel
    } else if mouse_wheel && tool != CanvasTool::Hand {
        WheelIntent::Zoom
    } else {
        WheelIntent::Pan
    }
}

/// The zoom after one wheel event: a notch scales proportionally, a
/// continuous gesture moves by its pixel delta. `delta_y` is positive when
/// the wheel turns away from the person (content moves down).
fn wheel_zoom(zoom: f64, mouse_wheel: bool, delta_y: f64) -> f64 {
    let next = if mouse_wheel {
        zoom * (1.0 + delta_y.signum() * MOUSE_WHEEL_ZOOM_FACTOR)
    } else {
        zoom + delta_y * 0.01
    };
    if delta_y == 0.0 {
        zoom
    } else {
        next.clamp(MIN_ZOOM, MAX_ZOOM)
    }
}

/// The zoom after one pinch event of `magnification` (macOS reports the
/// scale change, 0.1 for 10% larger). Chromium hands legacy the pinch as a
/// Control-wheel of `-100 * ln(scale)`, which its gesture path adds to the
/// zoom one hundredth at a time.
fn pinch_zoom(zoom: f64, magnification: f64) -> f64 {
    let scale = 1.0 + magnification;
    if scale <= 0.0 || magnification == 0.0 {
        return zoom;
    }
    (zoom + scale.ln()).clamp(MIN_ZOOM, MAX_ZOOM)
}

impl WorkspaceCanvas {
    /// Takes the wheel before the panels see it, so an unfocused panel never
    /// scrolls while the canvas pans or zooms (legacy prevents its default).
    pub(super) fn scene_wheel_capture(&self, cx: &Context<Self>) -> AnyElement {
        let listener = cx.listener(Self::scene_wheel);
        let pinch = cx.listener(Self::scene_pinch);
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let scroll_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && scroll_hitbox.should_handle_scroll(window)
                    {
                        listener(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                        pinch(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn scene_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The port comes back once the pointer moves.
        self.show_port(None, cx);
        if self.gesture_active() || self.dock_state.relation_drag.is_some() {
            cx.stop_propagation();
            return;
        }
        let mouse_wheel = !event.delta.precise();
        let modifiers = event.modifiers;
        let at = self.scene_point(event.position);
        let intent = wheel_intent(
            modifiers.platform || modifiers.control,
            self.focused_panel_at(at, window),
            mouse_wheel,
            self.dock_state.tool,
        );
        let Some(viewport) = self.viewport(window) else {
            return;
        };
        let delta = event.delta.pixel_delta(px(24.0));
        let delta = Point {
            x: f64::from(delta.x.as_f32()),
            y: f64::from(delta.y.as_f32()),
        };
        let (next, zoom) = match intent {
            WheelIntent::Panel => return,
            WheelIntent::Pan => (viewport.pan_by(delta), self.zoom),
            WheelIntent::Zoom => {
                let zoom = wheel_zoom(self.zoom, mouse_wheel, delta.y);
                (viewport.zoom_at(at, zoom), zoom)
            }
        };
        cx.stop_propagation();
        if let Some(origin) = next.and_then(|next| next.screen_to_canvas(Point { x: 0.0, y: 0.0 }))
        {
            self.set_camera(origin, zoom);
            cx.notify();
        }
    }

    /// A pinch zooms around the pinch point, over panels and empty canvas
    /// alike, like legacy's Control-wheel.
    fn scene_pinch(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.show_port(None, cx);
        cx.stop_propagation();
        if self.gesture_active() || self.dock_state.relation_drag.is_some() {
            return;
        }
        let Some(viewport) = self.viewport(window) else {
            return;
        };
        let zoom = pinch_zoom(self.zoom, f64::from(event.delta));
        let at = self.scene_point(event.position);
        if let Some(origin) = viewport
            .zoom_at(at, zoom)
            .and_then(|next| next.screen_to_canvas(Point { x: 0.0, y: 0.0 }))
        {
            self.set_camera(origin, zoom);
            cx.notify();
        }
    }

    /// Whether `at` (scene coordinates) is over the content of a focused
    /// panel: below the tab bar of the topmost node there, while selected.
    fn focused_panel_at(&self, at: Point, window: &Window) -> bool {
        let (Some(canvas), Some(viewport)) = (self.canvas(), self.viewport(window)) else {
            return false;
        };
        let (width, height) = self.scene_dimensions(window);
        viewport
            .projected_node_rects(canvas, |_| None)
            .filter_map(|(id, _, layout)| {
                let rect = super::scene_rect(viewport, layout, width, height)?;
                (at.x >= rect.x
                    && at.x <= rect.x + rect.width
                    && at.y >= rect.y
                    && at.y <= rect.y + rect.height)
                    .then_some((id, rect))
            })
            .last()
            .is_some_and(|(id, rect)| {
                self.selection.contains(id)
                    && at.y >= rect.y + self.dock_state.bars.node_tabs * self.zoom
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{ScrollDelta, point};

    #[test]
    fn the_wheel_follows_legacy_focus_and_tool_rules() {
        use CanvasTool::{Hand, Select};
        use WheelIntent::{Pan, Panel, Zoom};
        // Command/Control or a pinch zooms anywhere, even over focus.
        assert_eq!(wheel_intent(true, true, false, Hand), Zoom);
        // Inside focus scrolls the panel, for a wheel and a trackpad alike.
        assert_eq!(wheel_intent(false, true, true, Select), Panel);
        assert_eq!(wheel_intent(false, true, false, Select), Panel);
        // Outside focus a mouse wheel zooms with Select, a trackpad pans,
        // and the Hand tool always pans.
        assert_eq!(wheel_intent(false, false, true, Select), Zoom);
        assert_eq!(wheel_intent(false, false, false, Select), Pan);
        assert_eq!(wheel_intent(false, false, true, Hand), Pan);
    }

    #[test]
    fn an_explicit_wheel_zoom_increases_scale_at_the_viewport_center() {
        use cate_desktop::CanvasViewport;

        let delta = ScrollDelta::Pixels(point(px(0.0), px(120.0)));
        let mouse_wheel = !delta.precise();
        let center = Point { x: 600.0, y: 400.0 };
        let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 1.0, 1200.0, 800.0).unwrap();
        assert_eq!(
            wheel_intent(true, false, mouse_wheel, CanvasTool::Select),
            WheelIntent::Zoom
        );
        let zoom = wheel_zoom(
            1.0,
            mouse_wheel,
            f64::from(delta.pixel_delta(px(24.0)).y.as_f32()),
        );
        assert!(zoom > 1.0);
        let zoomed = viewport.zoom_at(center, zoom).unwrap();
        let anchor = viewport.screen_to_canvas(center).unwrap();
        let projected = zoomed.canvas_to_screen(anchor).unwrap();
        assert!((projected.x - center.x).abs() < 1e-9);
        assert!((projected.y - center.y).abs() < 1e-9);
        let alongside = Point {
            x: anchor.x + 30.0,
            y: anchor.y,
        };
        let projected = zoomed.canvas_to_screen(alongside).unwrap();
        assert!(projected.x - center.x > 30.0);
    }

    #[test]
    fn line_notches_zoom_and_precise_pixel_deltas_pan_even_at_the_same_magnitude() {
        let intent =
            |delta: ScrollDelta| wheel_intent(false, false, !delta.precise(), CanvasTool::Select);
        for notches in [1.0, -1.0, 2.0] {
            assert_eq!(
                intent(ScrollDelta::Lines(point(0.0, notches))),
                WheelIntent::Zoom
            );
        }
        for (x, y) in [(0.0, 3.5), (0.0, -7.25), (2.0, -120.0), (0.0, 1.0)] {
            assert_eq!(
                intent(ScrollDelta::Pixels(point(px(x), px(y)))),
                WheelIntent::Pan
            );
        }
    }

    #[test]
    fn a_notch_scales_and_a_gesture_moves_by_its_delta() {
        assert!((wheel_zoom(1.0, true, 24.0) - 1.15).abs() < 1e-9);
        assert!((wheel_zoom(1.0, true, -3.0) - 0.85).abs() < 1e-9);
        assert!((wheel_zoom(1.0, false, 10.0) - 1.1).abs() < 1e-9);
        assert_eq!(wheel_zoom(1.0, true, 0.0), 1.0);
        assert_eq!(wheel_zoom(MAX_ZOOM, true, 24.0), MAX_ZOOM);
        assert_eq!(wheel_zoom(MIN_ZOOM, true, -24.0), MIN_ZOOM);
    }

    #[test]
    fn a_pinch_adds_its_log_scale_to_the_zoom() {
        // Spreading the fingers by 10% adds ln(1.1), as legacy's Chromium
        // Control-wheel did; pinching back by the same scale returns.
        let wider = pinch_zoom(1.0, 0.1);
        assert!((wider - (1.0 + 1.1f64.ln())).abs() < 1e-9);
        assert!((pinch_zoom(wider, 1.0 / 1.1 - 1.0) - 1.0).abs() < 1e-9);
        assert_eq!(pinch_zoom(1.0, 0.0), 1.0);
        assert_eq!(pinch_zoom(1.0, -1.0), 1.0);
        assert_eq!(pinch_zoom(MAX_ZOOM, 0.5), MAX_ZOOM);
        assert_eq!(pinch_zoom(MIN_ZOOM, -0.5), MIN_ZOOM);
    }
}
