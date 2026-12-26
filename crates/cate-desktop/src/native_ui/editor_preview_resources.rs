use cate_client::{
    FileAttachment, FileBytes, FileConnectionIssue, FileReadFailure, FileReadId, FileReadResult,
};
use cate_desktop::{FilesView, LocalReconnectSession};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{FileHandoff, FilePath, MAX_FILE_PATH_UNITS, watch},
    repository_rpc::{MAX_REPOSITORY_IMAGE_BYTES, WorktreeRepositorySelection},
};
use gpui_kit::{
    RenderImage,
    base::text::editor_host::{BlockNode, Paragraph, parse_markdown},
};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{collections::BTreeMap, io::Cursor, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

const MAX_IMAGES: usize = watch::MAX_PATHS;
const MAX_IMAGE_BYTES: u32 = 512 * 1024;

/// How large an image may be before it is decoded.
#[derive(Clone, Copy)]
struct ImageLimits {
    bytes: usize,
    side: u32,
    pixels: u32,
}

const EDITOR_LIMITS: ImageLimits = ImageLimits {
    bytes: MAX_IMAGE_BYTES as usize,
    side: 1536,
    pixels: 1024 * 1024,
};
/// A comparison decodes one image at a time and keeps a small picture of it.
const REPOSITORY_LIMITS: ImageLimits = ImageLimits {
    bytes: MAX_REPOSITORY_IMAGE_BYTES,
    side: 16384,
    pixels: 24 * 1024 * 1024,
};
/// The longest side of an image in a comparison.
const REPOSITORY_SIDE: u32 = 768;
const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;
const MIN_REFRESH: Duration = Duration::from_secs(1);
const MAX_REFRESH: Duration = Duration::from_secs(4);
const BUSY_RETRY: Duration = Duration::from_millis(150);

pub(super) type PreviewImages = BTreeMap<String, Arc<RenderImage>>;

const OPEN_IMAGE_KEY: &str = "";

pub(super) enum PreviewSource<'a> {
    Markdown(&'a FilePath, &'a Arc<str>),
    Image(&'a FilePath),
    ScopedImage(&'a FilePath, &'a ScopedImageRead),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ScopedImageRead {
    Worktree(WorktreeRepositorySelection),
    Handoff(FileHandoff),
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum ImagePreview {
    #[default]
    Loading,
    Ready(Arc<RenderImage>),
    Unavailable,
}

#[derive(Default)]
pub(super) struct PreviewResources {
    scope: Option<Arc<Scope>>,
    images: Arc<PreviewImages>,
    scanned: bool,
    resources: Vec<Resource>,
    read: Option<Read>,
    job: Option<Job>,
    refresh_after: Option<Instant>,
    retry_after: Option<Instant>,
    watch_pending: bool,
    watch_retry: Option<Instant>,
}

struct Scope {
    attachment: FileAttachment,
    path: FilePath,
    text: Option<Arc<str>>,
    read: Option<ScopedImageRead>,
}

struct Resource {
    uri: String,
    path: FilePath,
    observed: Option<watch::State>,
    captured: Option<watch::State>,
    digest: Option<[u8; 32]>,
    unavailable: bool,
    decoding: Option<[u8; 32]>,
    due: Option<Instant>,
    interval: Duration,
}

impl Resource {
    fn new(uri: String, path: FilePath) -> Self {
        Self {
            uri,
            path,
            observed: None,
            captured: None,
            digest: None,
            unavailable: false,
            decoding: None,
            due: None,
            interval: MIN_REFRESH,
        }
    }

    fn schedule(&mut self, now: Instant, unchanged: bool) {
        self.interval = if unchanged {
            (self.interval * 2).min(MAX_REFRESH)
        } else {
            MIN_REFRESH
        };
        self.due = Some(now + self.interval);
    }
}

struct Read {
    scope: Arc<Scope>,
    index: usize,
    version: Option<watch::State>,
    id: FileReadId,
}

struct Job {
    scope: Arc<Scope>,
    result: oneshot::Receiver<Prepared>,
}

enum Prepared {
    Resources(Vec<Resource>),
    Image {
        uri: String,
        digest: [u8; 32],
        version: Option<watch::State>,
        image: Option<Arc<RenderImage>>,
    },
}

impl PreviewResources {
    pub(super) fn reconcile(
        &mut self,
        client: &mut LocalReconnectSession,
        view: FilesView,
        source: Option<PreviewSource<'_>>,
    ) -> Arc<PreviewImages> {
        let next = source
            .and_then(|source| match source {
                PreviewSource::Markdown(path, text)
                    if is_markdown(path) && text.len() <= MAX_MARKDOWN_BYTES =>
                {
                    Some((path, Some(text), None))
                }
                PreviewSource::Image(path) => Some((path, None, None)),
                PreviewSource::ScopedImage(path, read) => Some((path, None, Some(read))),
                _ => None,
            })
            .zip(client.session().files().attachment());
        if let Some(((path, text, read), attachment)) = next {
            if self.scope.as_ref().is_none_or(|scope| {
                scope.attachment != attachment
                    || &scope.path != path
                    || scope.read.as_ref() != read
                    || match (&scope.text, text) {
                        (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
                        (None, None) => false,
                        _ => true,
                    }
            }) {
                self.retire(client, view);
                self.scope = Some(Arc::new(Scope {
                    attachment,
                    path: path.clone(),
                    text: text.cloned(),
                    read: read.cloned(),
                }));
                if text.is_none() {
                    self.scanned = true;
                    let mut resource = Resource::new(OPEN_IMAGE_KEY.into(), path.clone());
                    // The ordinary file watch cannot authorize a scoped read.
                    resource.due = read.is_some().then(Instant::now);
                    self.resources.push(resource);
                }
            }
        } else if self.scope.is_some() {
            self.retire(client, view);
        }

        self.drive_watch(client, view);
        self.finish_job();
        if let Some(read) = &self.read
            && let Some(result) = client.take_file_result_for(read.id)
        {
            let read = self.read.take().expect("matching read owner");
            self.complete_read(read, result);
        }

        if self.job.is_none()
            && self.read.is_none()
            && let Some(scope) = self.scope.as_ref().map(Arc::clone)
        {
            if !self.scanned {
                self.scanned = true;
                if let Some(text) = scope.text.clone() {
                    let path = scope.path.clone();
                    self.job = Some(run_job(scope, move || {
                        Prepared::Resources(scan_images(&path, &text))
                    }));
                }
            } else {
                self.start_read(client, scope);
            }
        }
        Arc::clone(&self.images)
    }

    pub(super) fn open_image(&self) -> ImagePreview {
        if let Some(image) = self.images.get(OPEN_IMAGE_KEY) {
            ImagePreview::Ready(Arc::clone(image))
        } else if self.resources.first().is_some_and(|resource| {
            resource.uri == OPEN_IMAGE_KEY && (resource.unavailable || resource.digest.is_some())
        }) {
            ImagePreview::Unavailable
        } else {
            ImagePreview::Loading
        }
    }

    pub(super) fn retire(&mut self, client: &mut LocalReconnectSession, view: FilesView) {
        if let Some(read) = self.read.take() {
            client.cancel_file_read(read.id);
        }
        client.cancel_file_watch(view);
        self.scope = None;
        self.scanned = false;
        self.resources.clear();
        self.refresh_after = None;
        self.retry_after = None;
        self.watch_pending = false;
        self.watch_retry = None;
        if !self.images.is_empty() {
            self.images = Arc::default();
        }
        // A running parser or decoder holds its slot through completion, so
        // successive source edits cannot start a pile of obsolete native jobs.
    }

    fn current(&self, scope: &Arc<Scope>) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|live| Arc::ptr_eq(live, scope))
    }

    fn accept_read(
        &self,
        read: &Read,
        response: FileReadResult,
    ) -> Option<Result<FileBytes, FileReadFailure>> {
        let resource = self.resources.get(read.index)?;
        if !self.current(&read.scope)
            || response.attachment != read.scope.attachment
            || response.read != read.id
            || response.path != resource.path
            || read.version != resource.observed
        {
            return None;
        }
        if response
            .result
            .as_ref()
            .is_ok_and(|file| file.bytes.len() > MAX_IMAGE_BYTES as usize)
        {
            return None;
        }
        Some(response.result)
    }

    fn complete_read(&mut self, read: Read, response: FileReadResult) {
        let Some(outcome) = self.accept_read(&read, response) else {
            return;
        };
        let resource = &mut self.resources[read.index];
        let now = Instant::now();
        let fallback = self.watch_retry.is_some();
        match outcome {
            Ok(bytes) => {
                resource.captured = read.version;
                resource.unavailable = false;
                let unchanged = resource.digest == Some(bytes.sha256);
                if fallback {
                    resource.schedule(now, unchanged);
                }
                if !unchanged {
                    let uri = resource.uri.clone();
                    let digest = bytes.sha256;
                    let version = read.version;
                    let format = image_format(&resource.path);
                    resource.decoding = Some(digest);
                    self.job = Some(run_job(read.scope, move || {
                        // The captured bytes choose the decoder (legacy
                        // magic-byte sniffing); the name is the fallback.
                        let image = match sniffed_format(&bytes.bytes) {
                            Some(format) => decode_image(format, bytes.bytes),
                            None if is_svg(&bytes.bytes) => decode_svg(&bytes.bytes),
                            None => format.and_then(|format| decode_image(format, bytes.bytes)),
                        };
                        Prepared::Image {
                            uri,
                            digest,
                            version,
                            image,
                        }
                    }));
                }
            }
            Err(failure) => {
                let scoped = read.scope.read.is_some();
                // An open image whose first read fails shows Unavailable
                // instead of loading forever; a later retry can still show it.
                let first_open = resource.uri == OPEN_IMAGE_KEY
                    && resource.digest.is_none()
                    && !self.images.contains_key(&resource.uri);
                if scoped
                    || first_open
                    || matches!(failure, FileReadFailure::Remote(error)
                    if matches!(error.code, RpcErrorCode::Gone | RpcErrorCode::Unauthorized
                        | RpcErrorCode::InvalidRequest | RpcErrorCode::ResourceExhausted))
                {
                    if self.images.contains_key(&resource.uri) {
                        Arc::make_mut(&mut self.images).remove(&resource.uri);
                    }
                    resource.captured = None;
                    resource.digest = None;
                    resource.unavailable = true;
                }
                if !scoped {
                    resource.schedule(now, fallback);
                }
            }
        }
    }

    fn drive_watch(&mut self, client: &mut LocalReconnectSession, view: FilesView) {
        if self.scope.as_ref().is_none_or(|scope| scope.read.is_some()) || self.resources.is_empty()
        {
            return;
        }
        let now = Instant::now();
        if let Some(result) = client.take_file_watch_result(view) {
            self.watch_pending = false;
            match result {
                Ok(snapshot) if snapshot.states.len() == self.resources.len() => {
                    self.watch_retry = None;
                    for (index, state) in snapshot.states.into_iter().enumerate() {
                        if self
                            .read
                            .as_ref()
                            .is_some_and(|read| read.index == index && read.version != Some(state))
                            && let Some(retired) = self.read.take()
                        {
                            client.cancel_file_read(retired.id);
                        }
                        self.observe(index, state, now);
                    }
                }
                _ => self.enable_fallback(now),
            }
        }
        if !self.watch_pending && self.watch_retry.is_none_or(|retry| retry <= now) {
            let request = watch::Request {
                paths: self
                    .resources
                    .iter()
                    .map(|resource| watch::Path {
                        path: resource.path.clone(),
                        max_bytes: MAX_IMAGE_BYTES,
                        after: resource.observed,
                    })
                    .collect(),
            };
            if client.start_file_watch(view, request) {
                self.watch_pending = true;
            } else {
                self.enable_fallback(now);
            }
        }
    }

    fn observe(&mut self, index: usize, state: watch::State, now: Instant) {
        let resource = &mut self.resources[index];
        let changed = resource.observed != Some(state);
        resource.observed = Some(state);
        if changed {
            resource.decoding = None;
            resource.unavailable = state == watch::State::Unavailable;
        }
        if state == watch::State::Unavailable {
            resource.captured = None;
            resource.digest = None;
            resource.due = None;
            if self.images.contains_key(&resource.uri) {
                Arc::make_mut(&mut self.images).remove(&resource.uri);
            }
        } else if resource.captured == Some(state) {
            // Healthy, unchanged watches do not consume a bulk ticket.
            resource.due = None;
        } else if changed {
            resource.due = Some(now);
        } else if !self.read.as_ref().is_some_and(|read| read.index == index) {
            resource.due.get_or_insert(now);
        }
    }

    fn enable_fallback(&mut self, now: Instant) {
        self.watch_retry = Some(now + MIN_REFRESH);
        for resource in &mut self.resources {
            resource.due.get_or_insert(now);
        }
    }

    fn start_read(&mut self, client: &mut LocalReconnectSession, scope: Arc<Scope>) {
        let now = Instant::now();
        let Some((index, deadline)) = self.next_capture() else {
            return;
        };
        if now < deadline {
            return;
        }
        let resource = &mut self.resources[index];
        let read = match &scope.read {
            Some(ScopedImageRead::Worktree(checkout)) => client.read_worktree_file_owned(
                checkout.clone(),
                resource.path.clone(),
                MAX_IMAGE_BYTES,
            ),
            Some(ScopedImageRead::Handoff(proof)) => {
                client.read_handoff_file_owned(proof.clone(), MAX_IMAGE_BYTES)
            }
            None => client.read_file_owned(resource.path.clone(), MAX_IMAGE_BYTES),
        };
        match read {
            Ok(id) => {
                self.retry_after = None;
                resource.due = None;
                if self.watch_retry.is_some() {
                    self.refresh_after = Some(now + MIN_REFRESH);
                }
                self.read = Some(Read {
                    scope,
                    index,
                    version: resource.observed,
                    id,
                });
            }
            Err(FileConnectionIssue::Busy) => self.retry_after = Some(now + BUSY_RETRY),
            Err(_) if scope.read.is_some() => {
                resource.due = None;
                resource.unavailable = true;
            }
            Err(_) => {
                resource.schedule(now, true);
            }
        }
    }

    fn next_capture(&self) -> Option<(usize, Instant)> {
        let (index, due) = self
            .resources
            .iter()
            .enumerate()
            .filter_map(|(index, resource)| resource.due.map(|due| (index, due)))
            .min_by_key(|(_, due)| *due)?;
        let throttle = self.watch_retry.and(self.refresh_after).unwrap_or(due);
        let due = due.max(throttle).max(self.retry_after.unwrap_or(due));
        Some((index, due))
    }

    /// Wake for active decoding or the next visible raster refresh.
    pub(super) async fn wait_for_job(&mut self) {
        if let Some(job) = self.job.as_mut() {
            let result = (&mut job.result).await.ok();
            self.complete_job(result);
        } else {
            let capture = self
                .read
                .is_none()
                .then(|| self.next_capture())
                .flatten()
                .map(|(_, deadline)| deadline);
            let watch_retry = self.watch_retry.filter(|_| !self.watch_pending);
            if let Some(deadline) = capture.into_iter().chain(watch_retry).min() {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        }
    }

    fn finish_job(&mut self) {
        let Some(job) = self.job.as_mut() else {
            return;
        };
        let result = match job.result.try_recv() {
            Ok(result) => Some(result),
            Err(oneshot::error::TryRecvError::Closed) => None,
            Err(oneshot::error::TryRecvError::Empty) => return,
        };
        self.complete_job(result);
    }

    fn complete_job(&mut self, result: Option<Prepared>) {
        let job = self.job.take().expect("finished preview job");
        if !self.current(&job.scope) {
            return;
        }
        match result {
            Some(Prepared::Resources(resources)) => self.resources = resources,
            Some(Prepared::Image {
                uri,
                digest,
                version,
                image,
            }) => {
                let Some(resource) = self.resources.iter_mut().find(|resource| {
                    resource.uri == uri
                        && resource.decoding == Some(digest)
                        && resource.observed == version
                }) else {
                    return;
                };
                resource.decoding = None;
                resource.digest = Some(digest);
                if let Some(image) = image {
                    Arc::make_mut(&mut self.images).insert(uri, image);
                } else {
                    self.clear_image(&uri);
                }
            }
            _ => {}
        }
    }

    fn clear_image(&mut self, uri: &str) {
        if self.images.contains_key(uri) {
            Arc::make_mut(&mut self.images).remove(uri);
        }
    }
}

fn run_job(scope: Arc<Scope>, work: impl FnOnce() -> Prepared + Send + 'static) -> Job {
    let (send, result) = oneshot::channel();
    drop(tokio::task::spawn_blocking(move || {
        let _ = send.send(work());
    }));
    Job { scope, result }
}

fn scan_images(document: &FilePath, text: &str) -> Vec<Resource> {
    let Ok(blocks) = parse_markdown(text, Arc::default()) else {
        return Vec::new();
    };
    let mut pending = vec![blocks.iter()];
    let mut images = Vec::new();
    while let Some(level) = pending.last_mut() {
        match level.next() {
            Some(
                BlockNode::Root { children, .. }
                | BlockNode::Blockquote { children, .. }
                | BlockNode::Surface { children, .. }
                | BlockNode::List { children, .. }
                | BlockNode::ListItem { children, .. },
            ) => pending.push(children.iter()),
            Some(
                BlockNode::Paragraph(paragraph)
                | BlockNode::Heading {
                    children: paragraph,
                    ..
                },
            ) => {
                collect_images(document, paragraph, &mut images);
            }
            Some(BlockNode::Table(table)) => {
                for paragraph in table.rows().flatten() {
                    collect_images(document, paragraph, &mut images);
                    if images.len() == MAX_IMAGES {
                        break;
                    }
                }
            }
            Some(_) => {}
            None => {
                pending.pop();
            }
        }
        if images.len() == MAX_IMAGES {
            break;
        }
    }
    images
}

fn collect_images(document: &FilePath, paragraph: &Paragraph, images: &mut Vec<Resource>) {
    for node in paragraph.children() {
        if let Some(image) = node.as_image() {
            let uri: &str = image.url.as_ref();
            if let Some(path) = image_path(document, uri)
                && images.iter().all(|resource| resource.uri != uri)
            {
                images.push(Resource::new(uri.into(), path));
                if images.len() == MAX_IMAGES {
                    break;
                }
            }
        }
    }
}

/// Whether the runtime wrote this file to hold a text for an editor.
pub(super) fn is_draft(path: &FilePath) -> bool {
    matches!(path, FilePath::Utf8(path) if path.starts_with(".cate/tmp/"))
}

pub(super) fn is_markdown(path: &FilePath) -> bool {
    match path {
        FilePath::Utf8(path) => path.as_bytes().last_chunk::<3>(),
        FilePath::UnixBytes(path) => path.last_chunk::<3>(),
        FilePath::WindowsUtf16(_) => return false,
    }
    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".md"))
}

fn image_path(document: &FilePath, uri: &str) -> Option<FilePath> {
    if uri.len() > MAX_FILE_PATH_UNITS
        || preview_format(uri.as_bytes()).is_none()
        || uri.contains(['\\', ':', '%', '?', '#'])
        || uri.chars().any(char::is_control)
    {
        return None;
    }
    let mut path = match document {
        FilePath::Utf8(document) => FilePath::Utf8(
            document
                .rsplit_once('/')
                .map_or(".", |(parent, _)| parent)
                .to_owned(),
        ),
        FilePath::UnixBytes(document) => {
            let parent = document
                .iter()
                .rposition(|byte| *byte == b'/')
                .map_or(b".".as_slice(), |split| &document[..split]);
            FilePath::UnixBytes(parent.to_vec())
        }
        FilePath::WindowsUtf16(_) => return None,
    };
    for name in uri.strip_prefix("./").unwrap_or(uri).split('/') {
        path = path.join_name(&FilePath::Utf8(name.into()))?;
    }
    Some(path)
}

/// Whether `path` opens as an image preview: a raster format or SVG
/// (legacy `PREVIEW_EXTENSIONS`).
pub(super) fn opens_as_image(path: &FilePath) -> bool {
    let svg = |path: &[u8]| {
        path.last_chunk::<4>()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".svg"))
    };
    image_format(path).is_some()
        || match path {
            FilePath::Utf8(path) => svg(path.as_bytes()),
            FilePath::UnixBytes(path) => svg(path),
            FilePath::WindowsUtf16(_) => false,
        }
}

pub(super) fn image_format(path: &FilePath) -> Option<ImageFormat> {
    match path {
        FilePath::Utf8(path) => preview_format(path.as_bytes()),
        FilePath::UnixBytes(path) => preview_format(path),
        FilePath::WindowsUtf16(_) => None,
    }
}

fn preview_format(path: &[u8]) -> Option<ImageFormat> {
    let dot = path.iter().rposition(|byte| *byte == b'.')?;
    let extension = &path[dot + 1..];
    if extension.eq_ignore_ascii_case(b"png") {
        Some(ImageFormat::Png)
    } else if extension.eq_ignore_ascii_case(b"jpg") || extension.eq_ignore_ascii_case(b"jpeg") {
        Some(ImageFormat::Jpeg)
    } else if extension.eq_ignore_ascii_case(b"webp") {
        Some(ImageFormat::WebP)
    } else {
        None
    }
}

/// A previewable raster format recognized from the bytes themselves.
fn sniffed_format(bytes: &[u8]) -> Option<ImageFormat> {
    image::guess_format(bytes).ok().filter(|format| {
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        )
    })
}

/// Legacy `detectTypeFromBytes`: an SVG names its element in the first
/// 256 bytes.
fn is_svg(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(256)]
        .windows(4)
        .any(|window| window == b"<svg")
}

/// Renders an SVG at its own size. Like an `<img>`, it loads no external
/// resources: only inline `data:` images.
fn decode_svg(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    render_svg(bytes, EDITOR_LIMITS, None)
}

fn render_svg(
    bytes: &[u8],
    limits: ImageLimits,
    largest_side: Option<u32>,
) -> Option<Arc<RenderImage>> {
    use resvg::{tiny_skia, usvg};
    if bytes.len() > limits.bytes {
        return None;
    }
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).ok()?;
    let size = tree.size().to_int_size();
    let scale = largest_side.map_or(1.0, |side| {
        (side as f32 / size.width().max(size.height()) as f32).min(1.0)
    });
    let size = size.scale_by(scale)?;
    let (width, height) = (size.width(), size.height());
    image_dimensions(width, height, EDITOR_LIMITS)?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut pixels = image::RgbaImage::new(width, height);
    for (pixel, rendered) in pixels.pixels_mut().zip(pixmap.pixels()) {
        let color = rendered.demultiply();
        // The frame is BGRA, like the raster decoders' output.
        pixel.0 = [color.blue(), color.green(), color.red(), color.alpha()];
    }
    Some(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

fn decode_image(format: ImageFormat, bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_raster(format, bytes, EDITOR_LIMITS, None)
}

pub(super) fn decode_repository_image(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    // One comparison can display many pairs at once, so each keeps few pixels.
    let format = sniffed_format(&bytes);
    if let Some(format) = format
        && let Some(image) = decode_raster(
            format,
            bytes.clone(),
            REPOSITORY_LIMITS,
            Some(REPOSITORY_SIDE),
        )
    {
        return Some(image);
    }
    if format.is_none() && is_svg(&bytes) {
        return render_svg(&bytes, REPOSITORY_LIMITS, Some(REPOSITORY_SIDE));
    }
    // The first picture of an animation stands for it.
    let png = system_png(&bytes, REPOSITORY_LIMITS)?;
    decode_pixels(
        ImageFormat::Png,
        png,
        REPOSITORY_LIMITS,
        Some(REPOSITORY_SIDE),
    )
}

/// GIF, AVIF and what the decoders above refuse as PNG, by those of macOS.
#[allow(unsafe_code)] // AppKit messaging.
fn system_png(bytes: &[u8], limits: ImageLimits) -> Option<Vec<u8>> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use std::ffi::c_void;
    const PNG: usize = 4;
    let gif = bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a");
    let avif = bytes
        .get(4..12)
        .is_some_and(|kind| matches!(kind, b"ftypavif" | b"ftypavis"));
    if bytes.len() > limits.bytes || !(gif || avif || sniffed_format(bytes).is_some()) {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        // SAFETY: These are the published signatures of NSData,
        // NSBitmapImageRep and NSDictionary, which any thread may use. The
        // slice is copied before its NSData is released.
        unsafe {
            let data: Retained<AnyObject> = msg_send![
                class!(NSData),
                dataWithBytes: bytes.as_ptr().cast::<c_void>(),
                length: bytes.len()
            ];
            let bitmap: Option<Retained<AnyObject>> =
                msg_send![class!(NSBitmapImageRep), imageRepWithData: &*data];
            let bitmap = bitmap?;
            let width: isize = msg_send![&*bitmap, pixelsWide];
            let height: isize = msg_send![&*bitmap, pixelsHigh];
            image_dimensions(width.try_into().ok()?, height.try_into().ok()?, limits)?;
            let options: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionary];
            let png: Option<Retained<AnyObject>> =
                msg_send![&*bitmap, representationUsingType: PNG, properties: &*options];
            let png = png?;
            let start: *const c_void = msg_send![&*png, bytes];
            let length: usize = msg_send![&*png, length];
            Some(std::slice::from_raw_parts(start.cast::<u8>(), length).to_vec())
        }
    })
}

fn decode_raster(
    format: ImageFormat,
    bytes: Vec<u8>,
    limits: ImageLimits,
    thumbnail_side: Option<u32>,
) -> Option<Arc<RenderImage>> {
    if bytes.len() > limits.bytes {
        return None;
    }
    match format {
        ImageFormat::Png => static_png(&bytes, limits)?,
        ImageFormat::WebP => static_webp(&bytes, limits)?,
        _ => {}
    }
    decode_pixels(format, bytes, limits, thumbnail_side)
}

fn decode_pixels(
    format: ImageFormat,
    bytes: Vec<u8>,
    limits: ImageLimits,
    thumbnail_side: Option<u32>,
) -> Option<Arc<RenderImage>> {
    let mut decoder_limits = Limits::default();
    decoder_limits.max_image_width = Some(limits.side);
    decoder_limits.max_image_height = Some(limits.side);
    decoder_limits.max_alloc = Some(u64::from(limits.pixels) * 16);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(decoder_limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    image_dimensions(width, height, limits)?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    if let Some(side) = thumbnail_side
        && (image.width() > side || image.height() > side)
    {
        image = image.thumbnail(side, side);
    }
    let mut pixels = image.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

fn image_dimensions(width: u32, height: u32, limits: ImageLimits) -> Option<()> {
    ((1..=limits.side).contains(&width)
        && (1..=limits.side).contains(&height)
        && width.checked_mul(height)? <= limits.pixels)
        .then_some(())
}

fn static_png(bytes: &[u8], limits: ImageLimits) -> Option<()> {
    if bytes.len() > limits.bytes || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut chunks = &bytes[8..];
    if chunks.get(..8)? != b"\0\0\0\x0dIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(chunks.get(8..12)?.try_into().ok()?);
    let height = u32::from_be_bytes(chunks.get(12..16)?.try_into().ok()?);
    image_dimensions(width, height, limits)?;
    chunks = chunks.get(25..)?;
    let mut image_data = false;
    while !chunks.is_empty() {
        let length = u32::from_be_bytes(chunks.get(..4)?.try_into().ok()?) as usize;
        let kind = chunks.get(4..8)?;
        chunks = chunks.get(length.checked_add(12)?..)?;
        match kind {
            b"IDAT" => image_data = true,
            b"IEND" => return (image_data && length == 0 && chunks.is_empty()).then_some(()),
            // Static raster chunks, fixed-size color/physical metadata and
            // uncompressed EXIF (macOS writes it; the decoder applies its
            // orientation). Compressed metadata such as iCCP stays rejected.
            b"PLTE" | b"tRNS" | b"gAMA" | b"cHRM" | b"sRGB" | b"pHYs" | b"eXIf" => {}
            _ => return None,
        }
    }
    None
}

fn static_webp(bytes: &[u8], limits: ImageLimits) -> Option<()> {
    let riff_size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if bytes.get(..4)? != b"RIFF"
        || bytes.get(8..12)? != b"WEBP"
        || riff_size.checked_add(8)? != bytes.len()
    {
        return None;
    }
    let payload = bytes.get(12..)?;
    let mut chunks = payload;
    let mut canvas = None;
    let mut image = None;
    while !chunks.is_empty() {
        let tag = chunks.get(..4)?;
        let length = u32::from_le_bytes(chunks.get(4..8)?.try_into().ok()?) as usize;
        let (body, remainder) = chunks.get(8..)?.split_at_checked(length)?;
        let padding = length % 2;
        if padding != 0 && remainder.first() != Some(&0) {
            return None;
        }
        match tag {
            b"VP8X" if chunks.len() == payload.len() && length == 10 && body[0] & 0x02 == 0 => {
                let width = u32::from_le_bytes([body[4], body[5], body[6], 0]) + 1;
                let height = u32::from_le_bytes([body[7], body[8], body[9], 0]) + 1;
                image_dimensions(width, height, limits)?;
                canvas = Some((width, height));
            }
            b"VP8 " if image.is_none() && body.get(3..6)? == [0x9d, 0x01, 0x2a] => {
                let width = u16::from_le_bytes(body.get(6..8)?.try_into().ok()?) & 0x3fff;
                let height = u16::from_le_bytes(body.get(8..10)?.try_into().ok()?) & 0x3fff;
                image = Some((u32::from(width), u32::from(height)));
            }
            b"VP8L" if image.is_none() && body.first() == Some(&0x2f) => {
                let header = u32::from_le_bytes(body.get(1..5)?.try_into().ok()?);
                let width = (header & 0x3fff) + 1;
                let height = ((header >> 14) & 0x3fff) + 1;
                image = Some((width, height));
            }
            b"VP8X" | b"VP8 " | b"VP8L" | b"ANIM" | b"ANMF" => return None,
            _ => {}
        }
        chunks = remainder.get(padding..)?;
    }
    let (width, height) = image?;
    // An extended canvas can conceal larger dimensions used by the codec.
    if canvas.is_some_and(|dimensions| dimensions != (width, height)) {
        return None;
    }
    image_dimensions(width, height, limits)
}

#[cfg(test)]
#[path = "editor_preview_resources/editor_legacy.rs"]
mod editor_legacy;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::FileConnection;

    #[test]
    fn preview_resource_paths_only_accept_document_relative_supported_images() {
        let document = FilePath::UnixBytes(b"workspace/\xff/notes.md".to_vec());
        assert_eq!(
            image_path(&document, "./img/chart.PNG"),
            Some(FilePath::UnixBytes(
                b"workspace/\xff/img/chart.PNG".to_vec()
            ))
        );
        let root_document = FilePath::Utf8("readme.md".into());
        assert_eq!(
            image_path(&root_document, "chart.png"),
            Some(FilePath::Utf8("chart.png".into()))
        );
        assert_eq!(
            image_path(&root_document, "photos/chart.JpEg"),
            Some(FilePath::Utf8("photos/chart.JpEg".into()))
        );
        assert_eq!(
            image_path(&root_document, "photos/chart.WEbP"),
            Some(FilePath::Utf8("photos/chart.WEbP".into()))
        );
        assert_eq!(
            image_format(&FilePath::UnixBytes(b"workspace/\xff/image.webp".to_vec())),
            Some(ImageFormat::WebP)
        );
        for rejected in [
            "../secret.png",
            "assets/../secret.png",
            "assets//pic.png",
            "/absolute.png",
            "//remote/image.png",
            "https://example.invalid/image.png",
            "file:///path/image.png",
            "data:image/png,x.png",
            "C:\\path\\image.png",
            "%2e%2e/escape.png",
            "image.png?query=1.png",
            "image.png#fragment.png",
            "not-a-png.svg",
            "../photo.jpg",
            "https://example.invalid/photo.jpeg",
            "https://example.invalid/photo.webp",
        ] {
            assert_eq!(image_path(&document, rejected), None, "{rejected}");
        }
    }

    #[test]
    fn markdown_image_scan_queues_a_local_image_and_ignores_web_and_inline_sources() {
        let document = FilePath::Utf8("docs/guide/readme.md".into());
        let markdown = concat!(
            "![local](<img/a b.png>)\n\n",
            "![remote](https://example.com/a.png)\n\n",
            "![inline](data:image/png;base64,AA==)\n",
        );
        let resources = scan_images(&document, markdown);
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].uri, "img/a b.png");
        assert_eq!(
            resources[0].path,
            FilePath::Utf8("docs/guide/img/a b.png".into())
        );
    }

    #[test]
    #[ignore = "gap: markdown-preview-image-url-components"]
    fn markdown_image_scan_resolves_escaped_spaces_before_query_and_fragment() {
        let document = FilePath::Utf8("docs/guide/readme.md".into());
        let resources = scan_images(&document, "![local](./img/a%20b.png?raw=1#x)");
        assert_eq!(
            resources
                .into_iter()
                .map(|image| image.path)
                .collect::<Vec<_>>(),
            [FilePath::Utf8("docs/guide/img/a b.png".into())]
        );
    }

    #[test]
    #[ignore = "gap: markdown-preview-image-parent-within-workspace"]
    fn markdown_image_scan_resolves_ancestors_only_inside_the_workspace() {
        let document = FilePath::Utf8("docs/guide/readme.md".into());
        let markdown = "![local](../../assets/logo.png)\n\n![outside](../../../assets/logo.png)";
        let resources = scan_images(&document, markdown);
        assert_eq!(
            resources
                .into_iter()
                .map(|image| image.path)
                .collect::<Vec<_>>(),
            [FilePath::Utf8("assets/logo.png".into())]
        );
    }

    #[test]
    fn preview_parser_extracts_real_markdown_images_with_a_bounded_unique_queue() {
        let markdown = concat!(
            "![reference][graph]\n\n",
            "> ![duplicate](plot.webp)\n\n",
            "![outside](https://example.invalid/rem.png)\n\n",
            "```\n![literal](ignored.png)\n```\n\n",
            "- ![second](two.png)\n",
            "- ![third](three.png)\n",
            "- ![fourth](four.png)\n",
            "- ![ignored beyond budget](five.png)\n\n",
            "[graph]: plot.webp\n",
        );
        let resources = scan_images(&FilePath::Utf8("notes/readme.md".into()), markdown);
        let names: Vec<_> = resources
            .iter()
            .map(|resource| resource.uri.as_str())
            .collect();
        assert_eq!(names, ["plot.webp", "two.png", "three.png", "four.png"]);
    }

    #[test]
    fn preview_png_preflight_bounds_pixels_bytes_and_rejects_animation_and_metadata() {
        fn chunk(tag: &[u8; 4], body: &[u8], png: &mut Vec<u8>) {
            png.extend((body.len() as u32).to_be_bytes());
            png.extend(tag);
            png.extend(body);
            // The decoder verifies actual PNG CRC and compressed bytes.
            png.extend([0; 4]);
        }

        fn candidate(width: u32, height: u32, extra: Option<&[u8; 4]>) -> Vec<u8> {
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            let mut header = width.to_be_bytes().to_vec();
            header.extend(height.to_be_bytes());
            header.extend([8, 2, 0, 0, 0]);
            chunk(b"IHDR", &header, &mut png);
            if let Some(extra) = extra {
                chunk(extra, &[], &mut png);
            }
            chunk(b"IDAT", &[0], &mut png);
            chunk(b"IEND", &[], &mut png);
            png
        }

        let safe = candidate(32, 48, None);
        assert!(static_png(&safe, EDITOR_LIMITS).is_some());
        assert!(decode_image(ImageFormat::Png, safe.clone()).is_none());
        assert!(static_png(&safe[..safe.len() - 1], EDITOR_LIMITS).is_none());
        let mut oversized = safe;
        oversized.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        assert!(static_png(&oversized, EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(1300, 1300, None), EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(EDITOR_LIMITS.side + 1, 1, None), EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(0, 48, None), EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(32, 48, Some(b"acTL")), EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(32, 48, Some(b"iCCP")), EDITOR_LIMITS).is_none());
        assert!(static_png(&candidate(32, 48, Some(b"eXIf")), EDITOR_LIMITS).is_some());
    }

    #[test]
    fn repository_image_decodes_a_macos_png_with_exif() {
        // Shape written by NSBitmapImageRep: IHDR, sRGB, eXIf, IDAT, IEND.
        use image::ImageEncoder;
        let mut raw = Vec::new();
        image::codecs::png::PngEncoder::new(&mut raw)
            .write_image(
                &[8, 237, 61].repeat(64 * 64),
                64,
                64,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let mut exif = b"MM\0*\0\0\0\x08\0\0".to_vec();
        exif.extend([0; 4]);
        let mut chunk = (exif.len() as u32).to_be_bytes().to_vec();
        chunk.extend(b"eXIf");
        chunk.extend(&exif);
        let crc = !chunk[4..].iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
            })
        });
        chunk.extend(crc.to_be_bytes());
        let idat = raw.windows(4).position(|tag| tag == b"IDAT").unwrap() - 4;
        let png = [&raw[..idat], &chunk, &raw[idat..]].concat();
        assert!(decode_repository_image(png).is_some());
    }

    #[test]
    fn preview_jpeg_bounds_dimensions_and_decodes_a_single_frame() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(
                &[200, 49, 17].repeat(64),
                8,
                8,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let decoded = decode_image(ImageFormat::Jpeg, jpeg.clone()).unwrap();
        let pixels = decoded.as_bytes(0).unwrap();
        assert_eq!(pixels.len(), 8 * 8 * 4);
        assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| {
            pixel[0].abs_diff(17) <= 2
                && pixel[1].abs_diff(49) <= 2
                && pixel[2].abs_diff(200) <= 2
                && pixel[3] == 255
        }));
        assert_eq!(decoded.frame_count(), 1);
        assert!(decode_image(ImageFormat::Png, jpeg.clone()).is_none());

        let start = jpeg
            .windows(2)
            .position(|bytes| bytes == [0xff, 0xc0])
            .unwrap();
        assert!(decode_image(ImageFormat::Jpeg, jpeg[..start + 5].to_vec()).is_none());
        for (width, height) in [(1537u16, 8u16), (1200, 900), (0, 8)] {
            let mut oversized = jpeg.clone();
            oversized[start + 5..start + 7].copy_from_slice(&height.to_be_bytes());
            oversized[start + 7..start + 9].copy_from_slice(&width.to_be_bytes());
            assert!(decode_image(ImageFormat::Jpeg, oversized).is_none());
        }
        jpeg.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        assert!(decode_image(ImageFormat::Jpeg, jpeg).is_none());
    }

    // A solid 8x6 RGB image of [35, 121, 215] encoded with cwebp -q 85.
    const LOSSY_WEBP: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x3c, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0x30, 0x00, 0x00, 0x00, 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x08, 0x00, 0x06, 0x00,
        0x01, 0x00, 0x1c, 0x25, 0xa0, 0x02, 0x74, 0xba, 0x01, 0xf8, 0x01, 0xf8, 0x00, 0x03, 0xc8,
        0x00, 0xfe, 0xed, 0x90, 0x3f, 0xfe, 0xe7, 0x00, 0xa9, 0x0d, 0x9f, 0xde, 0xb7, 0xff, 0xb1,
        0x98, 0xfd, 0xa3, 0x3f, 0xc6, 0xf0, 0x00, 0x00,
    ];

    #[test]
    fn preview_webp_decodes_static_lossless_and_lossy_pixels() {
        let mut lossless = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut lossless)
            .encode(
                &[200, 49, 17, 128].repeat(48),
                8,
                6,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        let decoded = decode_image(ImageFormat::WebP, lossless).unwrap();
        assert_eq!(decoded.frame_count(), 1);
        assert_eq!(decoded.as_bytes(0).unwrap(), [17, 49, 200, 128].repeat(48));

        let decoded = decode_image(ImageFormat::WebP, LOSSY_WEBP.to_vec()).unwrap();
        assert_eq!(decoded.frame_count(), 1);
        let pixels = decoded.as_bytes(0).unwrap();
        assert_eq!(pixels.len(), 48 * 4);
        assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| {
            pixel[0].abs_diff(215) <= 5
                && pixel[1].abs_diff(121) <= 5
                && pixel[2].abs_diff(35) <= 5
                && pixel[3] == 255
        }));
    }

    #[test]
    fn preview_webp_refuses_animation_even_with_the_animation_flag_cleared() {
        // Two lossless 8x6 frames encoded with img2webp.
        let animation = [
            0x52, 0x49, 0x46, 0x46, 0x90, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x58, 0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x05,
            0x00, 0x00, 0x41, 0x4e, 0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
            0x00, 0x00, 0x41, 0x4e, 0x4d, 0x46, 0x2e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x07, 0x00, 0x00, 0x05, 0x00, 0x00, 0x78, 0x00, 0x00, 0x02, 0x56, 0x50,
            0x38, 0x4c, 0x16, 0x00, 0x00, 0x00, 0x2f, 0x07, 0x40, 0x01, 0x00, 0x07, 0xd0, 0xbc,
            0x8e, 0xf4, 0xba, 0xff, 0x01, 0x80, 0x20, 0xfc, 0x6f, 0x9b, 0x88, 0xe8, 0x7f, 0x08,
            0x41, 0x4e, 0x4d, 0x46, 0x2e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x07, 0x00, 0x00, 0x05, 0x00, 0x00, 0xb4, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c,
            0x16, 0x00, 0x00, 0x00, 0x2f, 0x07, 0x40, 0x01, 0x00, 0x07, 0xd0, 0x96, 0x36, 0xd7,
            0xa8, 0xff, 0x01, 0x80, 0x20, 0xfc, 0x6f, 0x9b, 0x88, 0xe8, 0x7f, 0x08,
        ];
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(animation)).unwrap();
        assert!(decoder.has_animation());
        assert!(decode_image(ImageFormat::WebP, animation.to_vec()).is_none());

        let mut mislabeled = animation[..30].to_vec();
        mislabeled[20] = 0;
        mislabeled.extend_from_slice(&LOSSY_WEBP[12..]);
        mislabeled.extend_from_slice(&animation[30..]);
        let riff_size = (mislabeled.len() - 8) as u32;
        mislabeled[4..8].copy_from_slice(&riff_size.to_le_bytes());
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(&mislabeled)).unwrap();
        assert!(!decoder.has_animation());
        assert!(decode_image(ImageFormat::WebP, mislabeled).is_none());
    }

    #[test]
    fn preview_webp_validates_chunk_bounds_and_both_dimension_headers() {
        let mut extended = LOSSY_WEBP[..12].to_vec();
        extended.extend_from_slice(b"VP8X\x0a\0\0\0\0\0\0\0\x07\0\0\x05\0\0");
        extended.extend_from_slice(&LOSSY_WEBP[12..]);
        let riff_size = (extended.len() - 8) as u32;
        extended[4..8].copy_from_slice(&riff_size.to_le_bytes());
        assert!(decode_image(ImageFormat::WebP, extended.clone()).is_some());
        extended[24] = 0; // Claims a one-pixel canvas for an eight-pixel payload.
        assert!(static_webp(&extended, EDITOR_LIMITS).is_none());

        for (width, height) in [(1537u16, 6u16), (1200, 900), (0, 6)] {
            let mut oversized = LOSSY_WEBP.to_vec();
            oversized[26..28].copy_from_slice(&width.to_le_bytes());
            oversized[28..30].copy_from_slice(&height.to_le_bytes());
            assert!(static_webp(&oversized, EDITOR_LIMITS).is_none());
        }

        let mut malformed = LOSSY_WEBP.to_vec();
        malformed[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_image(ImageFormat::WebP, malformed).is_none());
        assert!(decode_image(ImageFormat::WebP, LOSSY_WEBP[..67].to_vec()).is_none());
        let mut oversized = LOSSY_WEBP.to_vec();
        oversized.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        assert!(decode_image(ImageFormat::WebP, oversized).is_none());
    }

    #[test]
    fn preview_rejects_file_results_for_a_replaced_scope_or_resource() {
        let mut connection = FileConnection::default();
        let attachment = connection.attach().unwrap();
        let path = FilePath::Utf8("notes/plot.png".into());
        let id = connection
            .read_owned(path.clone(), MAX_IMAGE_BYTES)
            .unwrap();
        let scope = Arc::new(Scope {
            attachment,
            path: FilePath::Utf8("notes/README.md".into()),
            text: Some("![plot](plot.png)".into()),
            read: None,
        });
        let read = Read {
            scope: Arc::clone(&scope),
            index: 0,
            version: None,
            id,
        };
        let response = |attachment, path| FileReadResult {
            attachment,
            read: id,
            path,
            result: Ok(FileBytes {
                bytes: vec![1],
                sha256: [0; 32],
            }),
        };
        let mut preview = PreviewResources {
            scope: Some(Arc::clone(&scope)),
            resources: vec![Resource::new("plot.png".into(), path.clone())],
            ..PreviewResources::default()
        };
        assert_eq!(
            preview
                .accept_read(&read, response(attachment, path.clone()))
                .unwrap()
                .unwrap()
                .bytes,
            vec![1]
        );
        assert!(
            preview
                .accept_read(
                    &read,
                    response(attachment, FilePath::Utf8("other.png".into()))
                )
                .is_none()
        );
        let fresh_attachment = connection.attach().unwrap();
        assert!(
            preview
                .accept_read(&read, response(fresh_attachment, path.clone()))
                .is_none()
        );
        preview.scope = Some(Arc::new(Scope {
            attachment,
            path: scope.path.clone(),
            text: Some("No longer linked".into()),
            read: None,
        }));
        assert!(
            preview
                .accept_read(&read, response(attachment, path))
                .is_none()
        );
    }

    #[test]
    fn preview_stale_decode_cannot_replace_or_clear_the_fresh_same_path_image() {
        let mut connection = FileConnection::default();
        let attachment = connection.attach().unwrap();
        let scope = Arc::new(Scope {
            attachment,
            path: FilePath::Utf8("notes/README.md".into()),
            text: Some("![plot](plot.png)".into()),
            read: None,
        });
        let fresh = Arc::new(RenderImage::new(Vec::new()));
        let old = Arc::new(RenderImage::new(Vec::new()));
        let mut resource =
            Resource::new("plot.png".into(), FilePath::Utf8("notes/plot.png".into()));
        let latest = Some(watch::State::Present([4; 32]));
        resource.observed = latest;
        resource.decoding = Some([2; 32]);
        let mut preview = PreviewResources {
            scope: Some(scope.clone()),
            resources: vec![resource],
            ..PreviewResources::default()
        };
        for (digest, version, image) in [
            ([2; 32], latest, Some(fresh.clone())),
            ([1; 32], Some(watch::State::Present([3; 32])), Some(old)),
            ([2; 32], Some(watch::State::Present([3; 32])), None),
        ] {
            let (_sender, result) = oneshot::channel();
            preview.job = Some(Job {
                scope: scope.clone(),
                result,
            });
            preview.complete_job(Some(Prepared::Image {
                uri: "plot.png".into(),
                digest,
                version,
                image,
            }));
            assert!(Arc::ptr_eq(&preview.images["plot.png"], &fresh));
        }
    }

    #[test]
    fn preview_refresh_backs_off_unchanged_images_and_admits_the_earliest_due_path() {
        let now = Instant::now();
        let resource = |name: &str| Resource::new(name.into(), FilePath::Utf8(name.into()));
        let mut steady = resource("steady.png");
        steady.schedule(now, false);
        steady.schedule(now, true);
        assert_eq!(steady.due, Some(now + MIN_REFRESH * 2));
        steady.schedule(now, true);
        steady.schedule(now, true);
        assert_eq!(steady.due, Some(now + MAX_REFRESH));

        let mut changed = resource("changed.png");
        changed.schedule(now, false);
        let retry = now + MIN_REFRESH + BUSY_RETRY;
        let mut preview = PreviewResources {
            resources: vec![steady, changed],
            refresh_after: Some(retry),
            watch_retry: Some(now),
            ..PreviewResources::default()
        };
        assert_eq!(preview.next_capture(), Some((1, retry)));
        preview.resources.push(resource("new.png"));
        assert_eq!(preview.next_capture(), Some((1, retry)));
    }

    #[test]
    fn preview_healthy_watch_only_schedules_new_file_versions() {
        let now = Instant::now();
        let resource = Resource::new("plot.png".into(), FilePath::Utf8("plot.png".into()));
        let mut preview = PreviewResources {
            resources: vec![resource],
            ..PreviewResources::default()
        };
        assert_eq!(preview.next_capture(), None);
        let first = watch::State::Present([1; 32]);
        preview.observe(0, first, now);
        assert_eq!(preview.next_capture(), Some((0, now)));
        preview.resources[0].captured = Some(first);
        preview.observe(0, first, now + MAX_REFRESH);
        assert_eq!(preview.next_capture(), None);
        preview.observe(0, watch::State::Present([2; 32]), now + MAX_REFRESH);
        assert_eq!(preview.next_capture(), Some((0, now + MAX_REFRESH)));
        preview.observe(0, watch::State::Unavailable, now);
        assert_eq!(preview.next_capture(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn preview_retries_a_restored_watch_version_after_a_missing_capture() {
        let now = Instant::now();
        let mut connection = FileConnection::default();
        let attachment = connection.attach().unwrap();
        let path = FilePath::Utf8("plot.png".into());
        let id = connection
            .read_owned(path.clone(), MAX_IMAGE_BYTES)
            .unwrap();
        let scope = Arc::new(Scope {
            attachment,
            path: path.clone(),
            text: None,
            read: None,
        });
        let version = watch::State::Present([1; 32]);
        let mut resource = Resource::new(OPEN_IMAGE_KEY.into(), path.clone());
        resource.observed = Some(version);
        resource.captured = Some(version);
        resource.digest = Some([2; 32]);
        let mut preview = PreviewResources {
            scope: Some(scope.clone()),
            resources: vec![resource],
            images: Arc::new(BTreeMap::from([(
                OPEN_IMAGE_KEY.into(),
                Arc::new(RenderImage::new(Vec::new())),
            )])),
            watch_retry: Some(now + MIN_REFRESH),
            ..PreviewResources::default()
        };
        preview.complete_read(
            Read {
                scope,
                index: 0,
                version: Some(version),
                id,
            },
            FileReadResult {
                attachment,
                read: id,
                path,
                result: Err(FileReadFailure::Remote(cate_protocol::RpcError {
                    code: RpcErrorCode::Gone,
                    message: "image disappeared".into(),
                })),
            },
        );
        assert!(matches!(preview.open_image(), ImagePreview::Unavailable));

        // The original inode can return while the path watch is unavailable.
        // Recovering the same observation must not reuse a discarded capture.
        preview.watch_retry = None;
        preview.observe(0, version, now);
        assert_eq!(preview.next_capture(), Some((0, now + MIN_REFRESH * 2)));
    }

    #[test]
    fn a_comparison_shows_every_image_type_electron_shows() {
        const GIF: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x37, 0x61, 0x03, 0x00, 0x02, 0x00, 0x91, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xc8, 0x1e, 0x28, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x21, 0xf9, 0x04,
            0x04, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00,
            0x00, 0x02, 0x02, 0x8c, 0x5f, 0x00, 0x3b,
        ];
        const AVIF: &[u8] = &[
            0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70, 0x61, 0x76, 0x69, 0x66, 0x00, 0x00,
            0x00, 0x00, 0x61, 0x76, 0x69, 0x66, 0x6d, 0x69, 0x66, 0x31, 0x00, 0x00, 0x01, 0x4a,
            0x6d, 0x65, 0x74, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x21, 0x68, 0x64,
            0x6c, 0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x70, 0x69, 0x63, 0x74,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x24, 0x64, 0x69, 0x6e, 0x66, 0x00, 0x00, 0x00, 0x1c, 0x64, 0x72, 0x65,
            0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x75,
            0x72, 0x6c, 0x20, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0e, 0x70, 0x69, 0x74,
            0x6d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x23, 0x69, 0x69, 0x6e,
            0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x15, 0x69, 0x6e, 0x66,
            0x65, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x61, 0x76, 0x30, 0x31, 0x00,
            0x00, 0x00, 0x00, 0xaa, 0x69, 0x70, 0x72, 0x70, 0x00, 0x00, 0x00, 0x88, 0x69, 0x70,
            0x63, 0x6f, 0x00, 0x00, 0x00, 0x13, 0x63, 0x6f, 0x6c, 0x72, 0x6e, 0x63, 0x6c, 0x78,
            0x00, 0x02, 0x00, 0x02, 0x00, 0x06, 0x80, 0x00, 0x00, 0x00, 0x0c, 0x63, 0x6c, 0x6c,
            0x69, 0x00, 0xcb, 0x00, 0x40, 0x00, 0x00, 0x00, 0x14, 0x69, 0x73, 0x70, 0x65, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
            0x28, 0x63, 0x6c, 0x61, 0x70, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0xff, 0xc0, 0x00, 0x00, 0x00, 0x80, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x09, 0x69,
            0x72, 0x6f, 0x74, 0x00, 0x00, 0x00, 0x00, 0x10, 0x70, 0x69, 0x78, 0x69, 0x00, 0x00,
            0x00, 0x00, 0x03, 0x08, 0x08, 0x08, 0x00, 0x00, 0x00, 0x0c, 0x61, 0x76, 0x31, 0x43,
            0x81, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x1a, 0x69, 0x70, 0x6d, 0x61, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x07, 0x81, 0x02, 0x03, 0x06, 0x87,
            0x84, 0x85, 0x00, 0x00, 0x00, 0x1e, 0x69, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x00, 0x00,
            0x44, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x72,
            0x00, 0x00, 0x00, 0x2d, 0x00, 0x00, 0x00, 0x01, 0x6d, 0x64, 0x61, 0x74, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x3d, 0x12, 0x00, 0x0a, 0x0c, 0x00, 0x00, 0x00, 0x00,
            0x87, 0x3f, 0xfe, 0x04, 0x08, 0x08, 0x1a, 0x10, 0x32, 0x1b, 0x10, 0x01, 0x92, 0x00,
            0x08, 0x20, 0x82, 0x28, 0x03, 0x55, 0x57, 0xf6, 0x3b, 0xf6, 0x2a, 0x16, 0x2e, 0x53,
            0xbf, 0x9a, 0x14, 0xc9, 0x19, 0x7d, 0x50, 0xda, 0xc8,
        ];
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"3000\" height=\"2000\"/>";
        for (bytes, size) in [(GIF, (3, 2)), (AVIF, (3, 2)), (&svg[..], (768, 512))] {
            let image = decode_repository_image(bytes.to_vec()).unwrap();
            let shown = image.size(0);
            assert_eq!((shown.width.0, shown.height.0), size);
        }
        // Larger than the Editor previews.
        let mut wide = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(3000, 1000)
            .write_to(&mut wide, ImageFormat::Png)
            .unwrap();
        assert!(decode_image(ImageFormat::Png, wide.get_ref().clone()).is_none());
        let image = decode_repository_image(wide.into_inner()).unwrap();
        assert_eq!(image.size(0).width.0, 768);
        assert!(decode_repository_image(b"GIF89a".to_vec()).is_none());
        assert!(decode_repository_image(b"neither".to_vec()).is_none());
    }
}
