use super::{
    editor_preview_resources::ImagePreview, files_session::ImageSnapshot,
    repository::file_path_label,
};
use gpui_kit::{
    Context, ImageSource, IntoElement, ObjectFit, Render, Role, Window,
    component::{ActiveTheme, Sizable as _, spinner::Spinner},
    div, img,
    prelude::*,
    px,
};
use std::sync::Arc;

/// Like legacy FilePreview, an image fits the panel with no toolbar.
pub(super) struct ImageViewer {
    snapshot: Arc<ImageSnapshot>,
}

impl ImageViewer {
    pub fn new(snapshot: Arc<ImageSnapshot>) -> Self {
        Self { snapshot }
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<ImageSnapshot>, cx: &mut Context<Self>) {
        if !Arc::ptr_eq(&self.snapshot, &snapshot) {
            self.snapshot = snapshot;
            cx.notify();
        }
    }
}

impl Render for ImageViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = file_path_label(&self.snapshot.path);
        let viewport = div()
            .id("workspace-image-viewport")
            .flex_1()
            .min_h_0()
            .p_4()
            .flex()
            .items_center()
            .justify_center();
        match &self.snapshot.preview {
            ImagePreview::Ready(raster) => viewport.child(
                img(ImageSource::Render(Arc::clone(raster)))
                    .id("workspace-image")
                    .role(Role::Image)
                    .aria_label(label)
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
            preview => {
                let loading = matches!(preview, ImagePreview::Loading);
                let status = if loading {
                    format!("Loading {label}")
                } else {
                    "Couldn\u{2019}t open this document".to_owned()
                };
                viewport.child(
                    div()
                        .id("workspace-image-status")
                        .role(Role::Label)
                        .aria_value(status.clone())
                        .text_color(cx.theme().muted_foreground)
                        .map(|shown| {
                            if loading {
                                shown.child(Spinner::new().with_size(px(18.0)))
                            } else {
                                shown.child(status)
                            }
                        }),
                )
            }
        }
    }
}
