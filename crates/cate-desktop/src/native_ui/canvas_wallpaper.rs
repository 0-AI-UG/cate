//! The picture behind the canvas grid and panels: one of Cate's own, inside the
//! program, or an own image. It stays still while the canvas pans and zooms in
//! front of it. It is decoded once, away from the interface, and all windows
//! draw the same copy, no larger than a 4K screen.

use super::{WorkspacesView, bind_button_action, design, worker::Request};
use crate::native_ui::design::{ActiveCateTheme, Tipped, ui_px};
use cate_desktop::CanvasWallpaper;
use gpui_kit::{
    AnyElement, App, Context, Global, Image, ImageFormat, ObjectFit, PathPromptOptions,
    RenderImage, SharedString, WeakEntity, Window,
    component::{
        Selectable,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, Limits, imageops::FilterType};
use std::{
    fs::File,
    io::{BufRead, BufReader, Cursor, Seek},
    path::Path,
    sync::{Arc, LazyLock, Weak},
};

/// Longest edge kept of the image.
const MAX_EDGE: u32 = 3840;
/// Decoding needs no more than this, about a hundred megapixels.
const MAX_DECODED: u64 = 400 * 1024 * 1024;

/// A wallpaper that ships with Cate.
struct Builtin {
    /// In the stored setting, so it never changes.
    id: &'static str,
    name: &'static str,
    picture: &'static [u8],
    /// A small copy for the settings.
    thumbnail: LazyLock<Arc<Image>>,
}

macro_rules! builtin {
    ($id:literal, $name:literal, $file:literal) => {
        Builtin {
            id: $id,
            name: $name,
            picture: include_bytes!(concat!("../../../../assets/wallpapers/", $file, ".webp")),
            thumbnail: LazyLock::new(|| {
                const BYTES: &[u8] = include_bytes!(concat!(
                    "../../../../assets/wallpapers/",
                    $file,
                    "-thumb.webp"
                ));
                Arc::new(Image::from_bytes(ImageFormat::Webp, BYTES.to_vec()))
            }),
        }
    };
}

static BUILTINS: [Builtin; 5] = [
    builtin!("headland", "Headland", "headland-4k"),
    builtin!("mesa", "Mesa", "mesa-4k"),
    builtin!("delta", "Delta", "delta-4k"),
    builtin!("tarn", "Tarn", "tarn-4k"),
    builtin!("hillside", "Hillside", "hillside"),
];

/// The wallpaper a window shows, or waits for.
#[derive(Default)]
pub(super) struct Wallpaper {
    source: Option<CanvasWallpaper>,
    image: Option<Arc<RenderImage>>,
}

/// The wallpaper decoded last. The windows showing it keep it alive.
#[derive(Default)]
struct Decoded {
    source: Option<CanvasWallpaper>,
    image: Weak<RenderImage>,
    /// Windows to tell once it is decoded.
    waiting: Vec<WeakEntity<WorkspacesView>>,
}

impl Global for Decoded {}

fn decoder<R: BufRead + Seek + 'static>(picture: R) -> Option<impl ImageDecoder> {
    let mut reader = ImageReader::new(picture).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    reader.into_decoder().ok()
}

fn open(path: &Path) -> Option<impl ImageDecoder> {
    decoder(BufReader::new(File::open(path).ok()?))
}

fn load(source: &CanvasWallpaper) -> Option<Arc<RenderImage>> {
    match source {
        CanvasWallpaper::Builtin(id) => {
            let builtin = BUILTINS.iter().find(|builtin| builtin.id == id)?;
            decode(decoder(Cursor::new(builtin.picture))?)
        }
        CanvasWallpaper::Own(path) => decode(open(path)?),
    }
}

fn decode(mut decoder: impl ImageDecoder) -> Option<Arc<RenderImage>> {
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
pub(super) fn layer(image: &Arc<RenderImage>, percent: u8) -> AnyElement {
    img(Arc::clone(image))
        .opacity(f32::from(percent) / 100.0)
        .absolute()
        .inset_0()
        .size_full()
        .object_fit(ObjectFit::Cover)
        .into_any_element()
}

/// Decodes `source` and hands it to every window that waits for it.
fn start_decoding(source: CanvasWallpaper, cx: &mut App) {
    let decoding = source.clone();
    let image = cx.background_spawn(async move { load(&decoding) });
    cx.spawn(async move |cx| {
        let image = image.await;
        cx.update(|cx| {
            let decoded = cx.default_global::<Decoded>();
            if decoded.source.as_ref() != Some(&source) {
                return;
            }
            decoded.image = image.as_ref().map_or_else(Weak::new, Arc::downgrade);
            for view in std::mem::take(&mut decoded.waiting) {
                let _ = view.update(cx, |view, cx| {
                    if view.wallpaper.source.as_ref() == Some(&source) {
                        view.wallpaper.image.clone_from(&image);
                        view.sync_canvas(cx);
                    }
                });
            }
        });
    })
    .detach();
}

impl WorkspacesView {
    /// The decoded wallpaper; starts decoding a newly chosen one.
    pub(super) fn wallpaper(&mut self, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let source = &self.snapshot.canvas_wallpaper;
        if self.wallpaper.source != *source {
            self.wallpaper.source.clone_from(source);
            if let Some(old) = self.wallpaper.image.take() {
                cx.drop_image(old, None);
            }
            if let Some(source) = source.clone() {
                let view = cx.weak_entity();
                let decoded = cx.default_global::<Decoded>();
                if decoded.source.as_ref() != Some(&source) {
                    *decoded = Decoded {
                        source: Some(source.clone()),
                        ..Decoded::default()
                    };
                }
                self.wallpaper.image = decoded.image.upgrade();
                if self.wallpaper.image.is_none() {
                    decoded.waiting.push(view);
                    if decoded.waiting.len() == 1 {
                        start_decoding(source, cx);
                    }
                }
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
            let readable = cx.background_spawn(async move { open(&source).is_some() });
            let readable = readable.await;
            let _ = view.update(cx, |view, cx| {
                if readable {
                    view.request(
                        Request::SetCanvasWallpaper(Some(CanvasWallpaper::Own(path))),
                        cx,
                    );
                } else {
                    view.show_error("Cate cannot read this image.", cx);
                }
            });
        })
        .detach();
    }

    /// The wallpaper row of the Appearance page: none, Cate's own or an image
    /// of the person.
    pub(super) fn wallpaper_setting(&self, cx: &Context<Self>) -> AnyElement {
        let chosen = self.snapshot.canvas_wallpaper.as_ref();
        let own = matches!(chosen, Some(CanvasWallpaper::Own(_)));
        let swatch = |id: &'static str, name: &'static str, selected: bool| {
            Button::new(SharedString::from(format!("wallpaper-{id}")))
                .outline()
                .w(ui_px(80.0))
                .h(ui_px(48.0))
                .overflow_hidden()
                .selected(selected)
                .toggled(selected)
                .tip(name)
                .accessibility_label(format!("Canvas wallpaper: {name}"))
                .text_color(cx.cate().app.text_muted)
                .when(selected, |button| {
                    button.border_2().border_color(cx.cate().app.border_focus)
                })
        };
        let own_name = if own { "Custom" } else { "Upload…" };
        let swatches = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(bind_button_action(
                swatch("none", "None", chosen.is_none()).label("None"),
                cx,
                |view, _, cx| view.request(Request::SetCanvasWallpaper(None), cx),
            ))
            .children(BUILTINS.iter().map(|builtin| {
                let wallpaper = CanvasWallpaper::Builtin(builtin.id.into());
                let selected = chosen == Some(&wallpaper);
                let picture = img(Arc::clone(&builtin.thumbnail))
                    .flex_none()
                    .size_full()
                    .rounded(ui_px(5.0))
                    .object_fit(ObjectFit::Cover);
                bind_button_action(
                    swatch(builtin.id, builtin.name, selected)
                        .when(!selected, |picture| picture.ghost())
                        .p_0()
                        .child(picture),
                    cx,
                    move |view, _, cx| {
                        view.request(Request::SetCanvasWallpaper(Some(wallpaper.clone())), cx);
                    },
                )
            }))
            .child(bind_button_action(
                swatch("own", own_name, own).px_1().label(own_name),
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
        let own = CanvasWallpaper::Own(path.clone());
        let image = load(&own).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (3840, 768));
        assert_eq!(image.as_bytes(0).unwrap()[..4], [50, 100, 200, 255]);

        std::fs::write(&path, "no image").unwrap();
        assert!(open(&path).is_none() && load(&own).is_none());
    }

    fn mean<const N: usize>(pixels: &[[u8; N]]) -> [u64; N] {
        std::array::from_fn(|channel| {
            let sum: u64 = pixels.iter().map(|pixel| u64::from(pixel[channel])).sum();
            sum / pixels.len() as u64
        })
    }

    #[test]
    fn five_wallpapers_ship_with_cate_and_an_unknown_id_shows_none() {
        let names = BUILTINS.each_ref().map(|builtin| builtin.name);
        assert_eq!(names, ["Headland", "Mesa", "Delta", "Tarn", "Hillside"]);
        for builtin in &BUILTINS {
            assert_eq!(builtin.id, builtin.name.to_lowercase());
            let image = load(&CanvasWallpaper::Builtin(builtin.id.into())).unwrap();
            assert_eq!(image.size(0).width.0, 3840, "{}", builtin.id);
            // The small copy is of the same picture: its mean color is the same.
            let small = image::load_from_memory(builtin.thumbnail.bytes()).unwrap();
            let small = mean(small.into_rgb8().as_chunks::<3>().0);
            let [blue, green, red, _] = mean(image.as_bytes(0).unwrap().as_chunks::<4>().0);
            for (large, small) in [red, green, blue].into_iter().zip(small) {
                assert!(
                    large.abs_diff(small) <= 3,
                    "{}: {large} {small}",
                    builtin.id
                );
            }
        }
        assert!(load(&CanvasWallpaper::Builtin("lighthouse".into())).is_none());
    }
}
