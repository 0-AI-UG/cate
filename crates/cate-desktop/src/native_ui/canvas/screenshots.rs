//! Candidate files in the device screenshot directory. The capture marker is
//! checked by the shell because a screenshot can have any localized name.

use super::{
    WorkspaceCanvas,
    toolbar::{HoverIntent, HoverPart},
};
use crate::native_ui::{
    bind_button_action,
    design::{ActiveCateTheme, ui_px},
};
use cate_foundation::ConfinedDirectory;
use gpui_kit::{
    AnyElement, BackgroundExecutor, Context, ExternalDragPayload, ExternalPaths, FileDragPaths,
    FocusHandle, ImageSource, IntoElement, MouseButton, ObjectFit, RenderImage, Role, Task, Window,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
    relative,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, Limits};
use std::{
    collections::BTreeSet,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;

const MAX_RECENT: usize = 5;
const MAX_CAPTURE_BYTES: usize = 24 * 1024 * 1024;
const STABLE_AFTER: Duration = Duration::from_millis(500);
const MAX_PIXELS: u32 = 20_000_000;
const CAPTURE_MARKER: &str = "com.apple.metadata:kMDItemIsScreenCapture";

#[derive(Clone)]
pub(in crate::native_ui) struct Screenshot {
    capture: Capture,
    thumbnail: Arc<RenderImage>,
}

pub(in crate::native_ui) type Recent = watch::Receiver<Arc<[Screenshot]>>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Capture {
    pub path: PathBuf,
    modified: SystemTime,
    identity: (u64, u64),
    changed: (i64, i64),
}

#[derive(Default)]
pub(super) struct Shelf {
    shots: Arc<[Screenshot]>,
    catalog: Option<Task<()>>,
    dismissed: BTreeSet<Capture>,
    hover: HoverIntent,
    hover_task: Option<Task<()>>,
    preview: Option<Preview>,
    preview_loader: Option<Task<()>>,
}

struct Preview {
    capture: Capture,
    image: Option<Arc<RenderImage>>,
    loaded: bool,
    focus: FocusHandle,
}

impl WorkspaceCanvas {
    pub(in crate::native_ui) fn observe_screenshots(
        &mut self,
        mut recent: Recent,
        cx: &mut Context<Self>,
    ) {
        self.dock_state.screenshots.catalog = Some(cx.spawn(async move |view, cx| {
            loop {
                let shots = Arc::clone(&recent.borrow_and_update());
                if view
                    .update(cx, |view, cx| {
                        let shelf = &mut view.dock_state.screenshots;
                        shelf
                            .dismissed
                            .retain(|capture| shots.iter().any(|shot| &shot.capture == capture));
                        shelf.shots = shots;
                        cx.notify();
                    })
                    .is_err()
                    || recent.changed().await.is_err()
                {
                    return;
                }
            }
        }));
    }

    fn screenshot_hover(&mut self, part: HoverPart, hovered: bool, cx: &mut Context<Self>) {
        let shelf = &mut self.dock_state.screenshots;
        shelf.hover_task = shelf.hover.hover(part, hovered).map(|delay| {
            let wait = cx.background_executor().timer(delay);
            cx.spawn(async move |view, cx| {
                wait.await;
                let _ = view.update(cx, |view, cx| {
                    if view.dock_state.screenshots.hover.settle() {
                        cx.notify();
                    }
                });
            })
        });
    }

    fn open_screenshot(&mut self, capture: Capture, window: &mut Window, cx: &mut Context<Self>) {
        let shelf = &mut self.dock_state.screenshots;
        shelf.hover.close();
        shelf.hover_task = None;
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        shelf.preview = Some(Preview {
            capture: capture.clone(),
            image: None,
            loaded: false,
            focus,
        });
        let task = cx.background_executor().spawn(async move {
            let image = capture.render(2048);
            (capture, image)
        });
        shelf.preview_loader = Some(cx.spawn(async move |view, cx| {
            let (capture, image) = task.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(preview) = view.dock_state.screenshots.preview.as_mut()
                    && preview.capture == capture
                {
                    preview.image = image;
                    preview.loaded = true;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn close_screenshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shelf = &mut self.dock_state.screenshots;
        shelf.preview = None;
        shelf.preview_loader = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn adjacent_screenshot(&self, step: isize) -> Option<Capture> {
        let shelf = &self.dock_state.screenshots;
        let open = &shelf.preview.as_ref()?.capture;
        let mut visible = shelf.visible();
        if step < 0 {
            let mut older = None;
            for shot in visible {
                if &shot.capture == open {
                    return older;
                }
                older = Some(shot.capture.clone());
            }
            return None;
        }
        visible.find(|shot| &shot.capture == open)?;
        visible.next().map(|shot| shot.capture.clone())
    }

    fn move_screenshot(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(capture) = self.adjacent_screenshot(step) {
            self.open_screenshot(capture, window, cx);
        }
    }

    pub(super) fn screenshot_button(
        &self,
        horizontal: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let shelf = &self.dock_state.screenshots;
        let visible: Vec<_> = shelf.visible().collect();
        let first = *visible.first()?;
        let label = if visible.len() == 1 {
            "Recent screenshot".to_owned()
        } else {
            format!("{} recent screenshots", visible.len())
        };
        let trigger =
            self.screenshot_thumbnail(first, "canvas-recent-screenshot".into(), label, false, cx);
        let count = (visible.len() > 1).then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .rounded_full()
                .px_1()
                .bg(cx.cate().app.surface[3])
                .text_size(ui_px(9.0))
                .child(visible.len().to_string())
        });
        let popup = shelf.hover.open.then(|| {
            self.card(cx)
                .id("canvas-recent-screenshot-shelf")
                .role(Role::Group)
                .aria_label("Recent screenshots")
                .absolute()
                .when(horizontal, |card| card.bottom(relative(1.0)).right_0())
                .when(!horizontal, |card| card.right(relative(1.0)).bottom_0())
                .occlude()
                .p_2()
                .flex()
                .when(!horizontal, |card| card.w(ui_px(232.0)).flex_wrap())
                .gap_1()
                .children(visible.iter().enumerate().map(|(index, shot)| {
                    let capture = shot.capture.clone();
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(self.screenshot_thumbnail(
                            shot,
                            format!("canvas-recent-screenshot-{index}"),
                            "Open screenshot preview".into(),
                            true,
                            cx,
                        ))
                        .child(bind_button_action(
                            Button::new(format!("dismiss-canvas-screenshot-{index}"))
                                .ghost()
                                .small()
                                .label("Dismiss")
                                .accessibility_label("Dismiss screenshot preview"),
                            cx,
                            move |view, _, cx| {
                                let shelf = &mut view.dock_state.screenshots;
                                shelf.dismissed.insert(capture.clone());
                                if shelf
                                    .shots
                                    .iter()
                                    .all(|shot| shelf.dismissed.contains(&shot.capture))
                                {
                                    shelf.hover.close();
                                    shelf.hover_task = None;
                                }
                                cx.notify();
                            },
                        ))
                }))
                .on_hover(cx.listener(|view, hovered, _, cx| {
                    view.screenshot_hover(HoverPart::Menu, *hovered, cx);
                }))
        });
        Some(
            div()
                .id("canvas-recent-screenshot-control")
                .relative()
                .flex_none()
                .on_hover(cx.listener(|view, hovered, _, cx| {
                    view.screenshot_hover(HoverPart::Trigger, *hovered, cx);
                }))
                .child(trigger)
                .children(count)
                .children(popup)
                .into_any_element(),
        )
    }

    fn screenshot_thumbnail(
        &self,
        shot: &Screenshot,
        id: String,
        label: String,
        large: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let capture = shot.capture.clone();
        let image = Arc::clone(&shot.thumbnail);
        let ghost = Arc::clone(&image);
        let thumbnail = bind_button_action(
            Button::new(id.clone())
                .ghost()
                .small()
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(
                    screenshot_image(image)
                        .w(ui_px(if large { 56.0 } else { 20.0 }))
                        .h(ui_px(if large { 42.0 } else { 16.0 })),
                ),
            cx,
            move |view, window, cx| view.open_screenshot(capture.clone(), window, cx),
        );
        div()
            .id(format!("{id}-drag"))
            .on_drag(
                ExternalPaths(std::iter::once(shot.capture.path.clone()).collect()),
                move |_, _, _, cx| {
                    let ghost = Arc::clone(&ghost);
                    cx.new(|_| ScreenshotDrag(ghost))
                },
            )
            .external_drag_payload(|paths: &ExternalPaths, _, _| {
                Some(ExternalDragPayload::Files(FileDragPaths::new(
                    paths.paths().iter().cloned().map(|path| (path, false)),
                )))
            })
            .child(thumbnail)
            .into_any_element()
    }

    pub(super) fn screenshot_preview(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let preview = self.dock_state.screenshots.preview.as_ref()?;
        let close = bind_button_action(
            Button::new("canvas-close-screenshot")
                .ghost()
                .small()
                .label("Close")
                .accessibility_label("Close screenshot preview"),
            cx,
            Self::close_screenshot,
        );
        let status = if preview.loaded {
            "Could not read the screenshot."
        } else {
            "Loading screenshot…"
        };
        let body = preview.image.as_ref().map_or_else(
            || div().p_3().child(status).into_any_element(),
            |image| {
                screenshot_image(Arc::clone(image))
                    .size_full()
                    .into_any_element()
            },
        );
        Some(
            div()
                .id("canvas-screenshot-preview")
                .role(Role::Dialog)
                .aria_label("Screenshot preview")
                .track_focus(&preview.focus)
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.cate().app.surface[0].opacity(0.94))
                .flex()
                .flex_col()
                .p_8()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(
                    cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                        match event.keystroke.key.as_str() {
                            "escape" => view.close_screenshot(window, cx),
                            "left" => view.move_screenshot(-1, window, cx),
                            "right" => view.move_screenshot(1, window, cx),
                            _ => {}
                        }
                        cx.stop_propagation();
                    }),
                )
                .child(div().flex().justify_end().child(close))
                .child(div().flex_1().min_h_0().child(body))
                .into_any_element(),
        )
    }
}

impl Shelf {
    fn visible(&self) -> impl Iterator<Item = &Screenshot> {
        self.shots
            .iter()
            .filter(|shot| !self.dismissed.contains(&shot.capture))
    }
}

fn screenshot_image(image: Arc<RenderImage>) -> gpui_kit::Img {
    img(ImageSource::Render(image)).object_fit(ObjectFit::Contain)
}

struct ScreenshotDrag(Arc<RenderImage>);

impl gpui_kit::Render for ScreenshotDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        screenshot_image(Arc::clone(&self.0))
            .w(ui_px(72.0))
            .h(ui_px(54.0))
    }
}

impl Capture {
    /// Reads only the exact, bounded file selected from the recent list.
    pub fn read(&self) -> Option<Vec<u8>> {
        let parent = self.path.parent()?;
        let root = fs::canonicalize(parent).ok()?;
        let directory = ConfinedDirectory::open(&root).ok()?;
        let (bytes, metadata) = directory
            .read_unaliased_with_metadata(Path::new(self.path.file_name()?), MAX_CAPTURE_BYTES)
            .ok()?;
        ((metadata.dev(), metadata.ino()) == self.identity
            && (metadata.ctime(), metadata.ctime_nsec()) == self.changed
            && metadata.modified().ok()? == self.modified
            && fs::canonicalize(parent).ok()? == root)
            .then_some(bytes)
    }

    pub fn render(&self, side: u32) -> Option<Arc<RenderImage>> {
        let mut reader = ImageReader::new(io::Cursor::new(self.read()?))
            .with_guessed_format()
            .ok()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().ok()?;
        let (width, height) = decoder.dimensions();
        if width.checked_mul(height)? > MAX_PIXELS {
            return None;
        }
        let orientation = decoder.orientation().ok()?;
        let mut image = DynamicImage::from_decoder(decoder).ok()?;
        image.apply_orientation(orientation);
        if image.width() > side || image.height() > side {
            image = image.thumbnail(side, side);
        }
        let mut pixels = image.into_rgba8();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(Arc::new(RenderImage::new([Frame::new(pixels)])))
    }
}

/// Starts one catalog for all app windows, keeping disk access off the UI
/// thread. The app supplies its home directory at the composition boundary.
pub(in crate::native_ui) enum Location {
    System(PathBuf),
    Folder(PathBuf),
}

impl Location {
    fn directory(&self) -> PathBuf {
        match self {
            Self::System(home) => screenshot_directory(home),
            Self::Folder(directory) => directory.clone(),
        }
    }
}

pub(in crate::native_ui) fn observe(executor: &BackgroundExecutor, location: Location) -> Recent {
    let (publish, read) = watch::channel::<Arc<[Screenshot]>>(Arc::from([]));
    let started = SystemTime::now();
    let executor = executor.clone();
    executor
        .clone()
        .spawn(async move {
            let mut directory = location.directory();
            let mut directory_age = 0;
            while !publish.is_closed() {
                if directory_age == 5 {
                    directory = location.directory();
                    directory_age = 0;
                }
                let before = Arc::clone(&publish.borrow());
                let paths = recent(&directory, started, SystemTime::now(), |capture| {
                    before.iter().any(|shot| shot.capture == *capture) || marked(&capture.path)
                });
                let shots: Vec<_> = paths
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|capture| {
                        if let Some(old) = before.iter().find(|shot| shot.capture == capture) {
                            return Some(old.clone());
                        }
                        Some(Screenshot {
                            thumbnail: capture.render(256)?,
                            capture,
                        })
                    })
                    .collect();
                if !shots
                    .iter()
                    .map(|shot| &shot.capture)
                    .eq(before.iter().map(|shot| &shot.capture))
                {
                    publish.send_replace(shots.into());
                }
                directory_age += 1;
                executor.timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    read
}

fn screenshot_directory(home: &Path) -> PathBuf {
    let found = Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.screencapture", "location"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
    if let Some(location) = found {
        let location = location.trim();
        if let Some(relative) = location.strip_prefix("~/") {
            return home.join(relative);
        }
        if Path::new(location).is_absolute() {
            return location.into();
        }
    }
    home.join("Desktop")
}

fn marked(path: &Path) -> bool {
    rustix::fs::lgetxattr_query(path, CAPTURE_MARKER).is_ok()
}

/// Finds the newest stable captures created since app launch. Tests supply
/// their own marker reader, directory, and observation time.
pub(super) fn recent(
    directory: &Path,
    started: SystemTime,
    now: SystemTime,
    is_capture: impl Fn(&Capture) -> bool,
) -> io::Result<Vec<Capture>> {
    let mut candidates: Vec<_> = fs::read_dir(directory)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            let extension = path.extension()?.to_str()?.to_ascii_lowercase();
            if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp")
                || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let modified = metadata.modified().ok()?;
            (modified >= started
                && metadata.len() <= MAX_CAPTURE_BYTES as u64
                && now.duration_since(modified).ok()? >= STABLE_AFTER)
                .then_some(Capture {
                    path,
                    modified,
                    identity: (metadata.dev(), metadata.ino()),
                    changed: (metadata.ctime(), metadata.ctime_nsec()),
                })
        })
        .collect();
    candidates.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(candidates
        .into_iter()
        .filter(is_capture)
        .take(MAX_RECENT)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::FileTimes, io::Write as _, os::unix::fs::symlink};

    #[test]
    fn lists_only_marked_stable_regular_images_after_launch_newest_first() {
        let run = cate_test_support::TestRun::new().unwrap();
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let write_file = |name: &str, seconds| {
            let path = run.root().join(name);
            let mut file = fs::File::create(&path).unwrap();
            file.write_all(name.as_bytes()).unwrap();
            file.set_times(
                FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            )
            .unwrap();
            path
        };
        write_file("old.png", 9_999);
        write_file("unmarked.png", 10_011);
        write_file("still-writing.jpg", 10_012);
        write_file("ordinary.txt", 10_010);
        let older = write_file("localized name.PNG", 10_001);
        let newer = write_file("custom-name.jpeg", 10_009);
        symlink(&newer, run.root().join("link.png")).unwrap();
        fs::create_dir(run.root().join("directory.png")).unwrap();

        let list = recent(
            run.root(),
            start,
            start + Duration::from_secs(12),
            |capture| capture.path != run.root().join("unmarked.png"),
        )
        .unwrap();
        assert_eq!(
            list.iter().map(|shot| &shot.path).collect::<Vec<_>>(),
            [&newer, &older]
        );
        assert_eq!(list[0].read().as_deref(), Some(&b"custom-name.jpeg"[..]));
        fs::remove_file(&newer).unwrap();
        assert!(list[0].read().is_none());
        symlink(&older, &newer).unwrap();
        assert!(list[0].read().is_none());
    }

    #[test]
    fn preview_reads_the_marked_file_and_bounds_the_rendered_size() {
        let run = cate_test_support::TestRun::new().unwrap();
        let path = run.root().join("capture.png");
        let start = SystemTime::now();
        image::RgbaImage::from_pixel(600, 400, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let scan = || {
            recent(
                run.root(),
                start - Duration::from_secs(1),
                SystemTime::now() + STABLE_AFTER,
                |capture| marked(&capture.path),
            )
            .unwrap()
        };
        assert!(scan().is_empty());
        rustix::fs::lsetxattr(&path, CAPTURE_MARKER, b"1", rustix::fs::XattrFlags::CREATE).unwrap();
        let captures = scan();
        let capture = &captures[0];
        let thumbnail = capture.render(256).unwrap();
        assert_eq!(thumbnail.size(0).width.0, 256);
        assert_eq!(thumbnail.size(0).height.0, 171);
        fs::write(&path, "replaced").unwrap();
        assert!(capture.render(256).is_none());
    }
}
