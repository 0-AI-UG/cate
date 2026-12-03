use super::{
    bind_button_action, editor_preview_resources::ImagePreview, files_session::ImageSnapshot,
    repository::file_path_label,
};
use gpui_kit::{
    Context, ImageSource, IntoElement, ObjectFit, Render, Role, ScrollHandle, Window,
    base::{Disableable, Selectable},
    component::{ActiveTheme, button::Button},
    div, img, point,
    prelude::*,
    px,
};
use std::sync::Arc;

const MIN_ZOOM: f32 = 0.125;
const MAX_ZOOMED_SIDE: f32 = 16_384.0;
const ZOOM_STEP: f32 = 1.25;

#[derive(Clone, Copy, PartialEq)]
enum Zoom {
    Fit,
    Fixed(f32),
}

pub(super) struct ImageViewer {
    snapshot: Arc<ImageSnapshot>,
    zoom: Zoom,
    scroll: ScrollHandle,
}

impl ImageViewer {
    pub fn new(snapshot: Arc<ImageSnapshot>) -> Self {
        Self {
            snapshot,
            zoom: Zoom::Fit,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<ImageSnapshot>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.snapshot, &snapshot) {
            return;
        }
        let path_changed = self.snapshot.path != snapshot.path;
        self.snapshot = snapshot;
        if path_changed {
            self.zoom = Zoom::Fit;
            self.scroll.set_offset(point(px(0.0), px(0.0)));
        } else if let Zoom::Fixed(scale) = self.zoom
            && self.snapshot.raster().is_some()
        {
            self.set_zoom(Zoom::Fixed(scale.min(self.max_zoom())), cx);
        }
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: Zoom, cx: &mut Context<Self>) {
        if self.zoom != zoom && self.snapshot.raster().is_some() {
            self.zoom = zoom;
            self.scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        }
    }

    fn step_zoom(&mut self, step: f32, cx: &mut Context<Self>) {
        let Some(raster) = self.snapshot.raster() else {
            return;
        };
        let current = match self.zoom {
            Zoom::Fit => {
                let viewport = self.scroll.bounds().size;
                let image = raster.size(0);
                (viewport.width.as_f32() / image.width.0 as f32)
                    .min(viewport.height.as_f32() / image.height.0 as f32)
            }
            Zoom::Fixed(scale) => scale,
        };
        if current > 0.0 {
            let next = (current * step).clamp(MIN_ZOOM.min(current), self.max_zoom().max(current));
            if next != current {
                self.set_zoom(Zoom::Fixed(next), cx);
            }
        }
    }

    fn max_zoom(&self) -> f32 {
        self.snapshot.raster().map_or(1.0, |raster| {
            let size = raster.size(0);
            MAX_ZOOMED_SIDE / size.width.0.max(size.height.0) as f32
        })
    }
}

impl Render for ImageViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = file_path_label(&self.snapshot.path);
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let ready = self.snapshot.raster().is_some();
        let toolbar = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .id("workspace-image-path")
                    .role(Role::Label)
                    .aria_value(label.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(label),
            )
            .child(bind_button_action(
                Button::new("workspace-image-fit")
                    .label("Fit Image")
                    .selected(self.zoom == Zoom::Fit)
                    .disabled(!ready),
                cx,
                |viewer, _, cx| viewer.set_zoom(Zoom::Fit, cx),
            ))
            .child(bind_button_action(
                Button::new("workspace-image-actual-size")
                    .label("Actual Size")
                    .selected(self.zoom == Zoom::Fixed(1.0))
                    .disabled(!ready),
                cx,
                |viewer, _, cx| viewer.set_zoom(Zoom::Fixed(1.0), cx),
            ))
            .child(bind_button_action(
                Button::new("workspace-image-zoom-out")
                    .label("Zoom Out")
                    .disabled(
                        !ready || matches!(self.zoom, Zoom::Fixed(scale) if scale <= MIN_ZOOM),
                    ),
                cx,
                |viewer, _, cx| viewer.step_zoom(1.0 / ZOOM_STEP, cx),
            ))
            .child(bind_button_action(
                Button::new("workspace-image-zoom-in")
                    .label("Zoom In")
                    .disabled(
                        !ready
                            || matches!(self.zoom, Zoom::Fixed(scale) if scale >= self.max_zoom()),
                    ),
                cx,
                |viewer, _, cx| viewer.step_zoom(ZOOM_STEP, cx),
            ));
        let viewport = div()
            .id("workspace-image-viewport")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll);
        let content = match &self.snapshot.preview {
            ImagePreview::Ready(raster) => {
                let image = img(ImageSource::Render(Arc::clone(raster)));
                match self.zoom {
                    Zoom::Fit => viewport.child(image.size_full().object_fit(ObjectFit::Contain)),
                    Zoom::Fixed(scale) => {
                        let size = raster.size(0);
                        // Actual Size shows one image pixel per point, as
                        // the legacy preview and macOS Preview do.
                        let width = px(size.width.0 as f32 * scale);
                        let height = px(size.height.0 as f32 * scale);
                        viewport.child(
                            div()
                                .w(width)
                                .h(height)
                                .min_w_full()
                                .min_h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    image
                                        .w(width)
                                        .h(height)
                                        .flex_none()
                                        .object_fit(ObjectFit::Fill),
                                ),
                        )
                    }
                }
            }
            preview => {
                let status = if matches!(preview, ImagePreview::Loading) {
                    "Loading image…"
                } else {
                    "This image could not be previewed."
                };
                viewport.flex().items_center().justify_center().child(
                    div()
                        .id("workspace-image-status")
                        .role(Role::Label)
                        .aria_value(status)
                        .text_color(muted)
                        .child(status),
                )
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().flex_1().min_h_0().p_4().child(content))
    }
}
