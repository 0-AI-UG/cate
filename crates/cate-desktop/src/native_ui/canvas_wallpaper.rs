//! The image behind the canvas grid and panels. It stays still while the canvas
//! pans and zooms in front of it. A window decodes it once, away from the
//! interface, and keeps one copy no larger than a 4K screen for all its
//! canvases.

use super::{WorkspacesView, bind_button_action, design, worker::Request};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use gpui_kit::{
    AnyElement, Context, ObjectFit, PathPromptOptions, RenderImage, Window,
    component::{
        Selectable,
        button::Button,
    },
    div, img,
    prelude::*,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, Limits, imageops::FilterType};
use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Longest edge kept of the image.
const MAX_EDGE: u32 = 3840;
/// Decoding needs no more than this, about a hundred megapixels.
const MAX_DECODED: u64 = 400 * 1024 * 1024;

/// The wallpaper a window shows, or is decoding.
#[derive(Default)]
pub(super) struct Wallpaper {
    path: Option<PathBuf>,
    image: Option<Arc<RenderImage>>,
}

fn decoder(path: &Path) -> Option<impl ImageDecoder> {
    let mut reader = ImageReader::new(BufReader::new(File::open(path).ok()?))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    reader.into_decoder().ok()
}

fn decode(path: &Path) -> Option<Arc<RenderImage>> {
    let mut decoder = decoder(path)?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if image.width().max(image.height()) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, FilterType::Triangle);
    }
    image.apply_orientation(orientation);
    let mut pixels = image.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

/// The wallpaper layer of a canvas scene.
pub(super) fn layer(image: &Arc<RenderImage>) -> AnyElement {
    img(Arc::clone(image))
        .absolute()
        .inset_0()
        .size_full()
        .object_fit(ObjectFit::Cover)
        .into_any_element()
}

impl WorkspacesView {
    /// The decoded wallpaper; starts decoding a newly chosen one.
    pub(super) fn wallpaper(&mut self, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let path = &self.snapshot.canvas_wallpaper;
        if self.wallpaper.path != *path {
            self.wallpaper.path.clone_from(path);
            if let Some(old) = self.wallpaper.image.take() {
                cx.drop_image(old, None);
            }
            if let Some(path) = path.clone() {
                let source = path.clone();
                let decoded = cx.background_spawn(async move { decode(&source) });
                cx.spawn(async move |view, cx| {
                    let image = decoded.await;
                    let _ = view.update(cx, |view, cx| {
                        if view.wallpaper.path.as_ref() == Some(&path) {
                            view.wallpaper.image = image;
                            view.sync_canvas(cx);
                        }
                    });
                })
                .detach();
            }
        }
        self.wallpaper.image.clone()
    }

    fn choose_wallpaper(&mut self, cx: &mut Context<Self>) {
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as Wallpaper".into()),
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = pending.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = path.clone();
            let readable = cx.background_spawn(async move { decoder(&source).is_some() });
            let readable = readable.await;
            let _ = view.update(cx, |view, cx| {
                if readable {
                    view.request(Request::SetCanvasWallpaper(Some(path)), cx);
                } else {
                    view.show_error("Cate cannot read this image.", cx);
                }
            });
        })
        .detach();
    }

    /// The wallpaper row of the Appearance page: none or an own image.
    pub(super) fn wallpaper_setting(&self, cx: &Context<Self>) -> AnyElement {
        let own = self.snapshot.canvas_wallpaper.is_some();
        let swatch = |id: &'static str, label: &'static str, selected: bool| {
            Button::new(id)
                .outline()
                .w(ui_px(80.0))
                .h(ui_px(48.0))
                .selected(selected)
                .label(label)
                .accessibility_label(format!("Canvas wallpaper: {label}"))
                .text_color(cx.cate().app.text_muted)
        };
        let swatches = div()
            .flex()
            .gap_2()
            .child(bind_button_action(
                swatch("wallpaper-none", "None", !own),
                cx,
                |view, _, cx| view.request(Request::SetCanvasWallpaper(None), cx),
            ))
            .child(bind_button_action(
                swatch("wallpaper-own", if own { "Custom" } else { "Upload…" }, own),
                cx,
                |view, _: &mut Window, cx| view.choose_wallpaper(cx),
            ));
        design::setting_row("Canvas wallpaper", None, swatches, cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use image::{ImageFormat, Rgb, RgbImage};

    #[test]
    fn a_large_image_is_kept_at_screen_size_and_junk_at_none() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("wide.png");
        let wide = RgbImage::from_pixel(5000, 1000, Rgb([200, 100, 50]));
        wide.save_with_format(&path, ImageFormat::Png).unwrap();
        let image = decode(&path).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (3840, 768));
        assert_eq!(image.as_bytes(0).unwrap()[..4], [50, 100, 200, 255]);

        std::fs::write(&path, "no image").unwrap();
        assert!(decoder(&path).is_none() && decode(&path).is_none());
    }
}
