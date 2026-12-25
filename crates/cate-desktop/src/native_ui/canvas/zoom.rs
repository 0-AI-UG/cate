use super::{
    MAX_ZOOM, MIN_ZOOM, WorkspaceCanvas, camera::center_of, canvas_bounds,
    menu_commands::CanvasCommand,
};
use crate::native_ui::design::{ActiveCateTheme, Tip, Tipped, ui_px};
use cate_model::{Canvas, Rect, interaction::CanvasAction};
use gpui_kit::{AnyElement, Context, IntoElement, MouseButton, Role, Window, div, prelude::*};

/// Canvas points Zoom to Fit and Zoom to Selection leave around the panels.
const FIT_PADDING: f64 = 60.0;
/// One selected panel is not enlarged beyond this.
const ONE_PANEL_ZOOM: f64 = 1.5;

/// The zoom that shows `bounds` and `padding` around it in a `width` by
/// `height` scene, up to `limit` (legacy `fitRects`).
pub(super) fn fit_zoom(bounds: Rect, padding: f64, (width, height): (f64, f64), limit: f64) -> f64 {
    (width / (bounds.width + 2.0 * padding))
        .min(height / (bounds.height + 2.0 * padding))
        .clamp(MIN_ZOOM, limit)
}

impl WorkspaceCanvas {
    /// Shows every panel, enlarged up to the zoom limit.
    pub(super) fn zoom_to_fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(bounds) = self.canvas().and_then(canvas_bounds) {
            self.zoom_to(bounds, MAX_ZOOM, window, cx);
        }
    }

    /// Shows the selected panels, or every panel without a selection.
    pub(super) fn zoom_to_selection(&mut self, window: &Window, cx: &mut Context<Self>) {
        let selected = self.canvas().map(|canvas| Canvas {
            nodes: canvas
                .nodes
                .iter()
                .filter(|(id, _)| self.selection.contains(*id))
                .map(|(id, node)| (id.clone(), node.clone()))
                .collect(),
            ..Default::default()
        });
        let Some(selected) = selected.filter(|canvas| !canvas.nodes.is_empty()) else {
            return self.zoom_to_fit(window, cx);
        };
        let limit = if selected.nodes.len() == 1 {
            ONE_PANEL_ZOOM
        } else {
            MAX_ZOOM
        };
        if let Some(bounds) = canvas_bounds(&selected) {
            self.zoom_to(bounds, limit, window, cx);
        }
    }

    /// Shows `bounds`, enlarged up to `limit`.
    pub(super) fn zoom_to(
        &mut self,
        bounds: Rect,
        limit: f64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.gesture_active() {
            return;
        }
        self.frame(bounds, FIT_PADDING, limit, window);
        cx.notify();
    }

    /// Moves the camera to show `bounds` with `padding` around it, enlarged
    /// up to `limit`.
    pub(super) fn frame(&mut self, bounds: Rect, padding: f64, limit: f64, window: &Window) {
        let zoom = fit_zoom(bounds, padding, self.scene_dimensions(window), limit);
        self.move_camera(Some(center_of(bounds)), Some(zoom), window);
    }

    /// The zoom card's percent (legacy): a click moves the zoom back to
    /// 100%. Its accessible value is the shown percent.
    pub(super) fn zoom_button(&self, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let percent = format!("{}%", (self.zoom * 100.0).round());
        let hover = theme.hover;
        div()
            .id("canvas-reset-zoom")
            .role(Role::Button)
            .aria_label("Reset Zoom")
            .aria_value(percent.clone())
            .flex_none()
            .min_w(ui_px(40.0))
            .h(ui_px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .text_xs()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(move |button| button.bg(hover))
            .tip(
                Tip::new("Reset zoom")
                    .action(CanvasCommand::Action(CanvasAction::ZoomReset).action())
                    .top(),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, window, cx| view.set_zoom(1.0, window, cx)))
            .child(percent)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_enlarges_small_panels_up_to_the_limit() {
        let bounds = |width, height| Rect {
            x: -500.0,
            y: 80.0,
            width,
            height,
        };
        let fit = |bounds, limit| fit_zoom(bounds, FIT_PADDING, (1200.0, 800.0), limit);
        // The padding counts in canvas points, so it scales with the panels.
        assert_eq!(fit(bounds(480.0, 200.0), MAX_ZOOM), 2.0);
        assert_eq!(fit(bounds(480.0, 200.0), ONE_PANEL_ZOOM), 1.5);
        assert_eq!(fit(bounds(480.0, 680.0), MAX_ZOOM), 1.0);
        assert_eq!(fit(bounds(100.0, 60.0), MAX_ZOOM), 3.0);
        assert_eq!(fit(bounds(90_000.0, 60.0), MAX_ZOOM), 0.3);
    }
}
