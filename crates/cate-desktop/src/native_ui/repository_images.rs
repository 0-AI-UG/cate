use super::super::{editor_preview_resources::decode_repository_image, repository_diff};
use cate_client::{FileAttachment, FileConnectionIssue, FileReadId};
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        DiffRequest, DiffSide, RepositoryRevision, RepositorySide, RepositorySides,
        WorktreeRepositorySelection, WorktreeWatchCursor,
    },
};
use gpui_kit::RenderImage;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

const BUSY_RETRY: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::native_ui) enum ImagePatch {
    Comparison,
    Staged,
    Working,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum ImageSide {
    Missing,
    /// Beyond the size of a preview.
    Unavailable,
    Unreadable,
    Ready(Arc<RenderImage>),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum ImagePreview {
    Loading,
    Ready([ImageSide; 2]),
    /// Text the ordinary comparison leaves out.
    Text(Arc<LargeText>),
    LoadingText,
    TextUnavailable,
    Unavailable,
}

pub(in crate::native_ui) type ImageKey = (FilePath, ImagePatch);
pub(in crate::native_ui) type ImagePreviews = BTreeMap<ImageKey, ImagePreview>;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum ImageRevision {
    Primary(RepositoryRevision),
    Worktree(WorktreeWatchCursor),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) struct ImageRequest {
    pub checkout: Option<WorktreeRepositorySelection>,
    pub diff: DiffRequest,
    /// How to compare text; absent for an image.
    pub text: Option<TextComparison>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native_ui) struct TextComparison {
    pub ignore_whitespace: bool,
}

pub(in crate::native_ui) struct LargeText {
    pub diff: repository_diff::LargeDiff,
}

impl PartialEq for LargeText {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for LargeText {}

struct Entry {
    request: Arc<ImageRequest>,
    preview: ImagePreview,
}

struct Capture {
    key: ImageKey,
    request: Arc<ImageRequest>,
    id: FileReadId,
}

struct Decode {
    key: ImageKey,
    request: Arc<ImageRequest>,
    result: oneshot::Receiver<ImagePreview>,
}

#[derive(Default)]
pub(in crate::native_ui) struct RepositoryImages {
    scope: Option<(FileAttachment, ImageRevision)>,
    entries: BTreeMap<ImageKey, Entry>,
    read: Option<Capture>,
    decode: Option<Decode>,
    retry: Option<Instant>,
}

impl RepositoryImages {
    pub fn reconcile(
        &mut self,
        client: &mut LocalReconnectSession,
        revision: Option<ImageRevision>,
        wanted: BTreeMap<ImageKey, ImageRequest>,
    ) -> ImagePreviews {
        let scope = client.session().files().attachment().zip(revision);
        if self.scope != scope {
            self.scope = scope;
            self.entries.clear();
            self.retry = None;
        }
        let admitted = self.scope.is_some();
        self.entries
            .retain(|key, entry| admitted && wanted.get(key) == Some(entry.request.as_ref()));
        if admitted {
            for (key, request) in wanted {
                self.entries.entry(key).or_insert_with(|| Entry {
                    request: Arc::new(request),
                    preview: ImagePreview::Loading,
                });
            }
        }
        if self
            .read
            .as_ref()
            .is_some_and(|read| !self.current(&read.key, &read.request))
            && let Some(read) = self.read.take()
        {
            client.cancel_file_read(read.id);
            self.retry = None;
        }
        if let Some(decode) = &mut self.decode {
            match decode.result.try_recv() {
                Ok(result) => self.complete_decode(result),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.complete_decode(ImagePreview::Unavailable);
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(read) = &self.read
            && let Some(result) = client.take_file_result_for(read.id)
        {
            let read = self.read.take().expect("matching image read");
            let same_attachment = self
                .scope
                .as_ref()
                .is_some_and(|(attachment, _)| *attachment == result.attachment);
            if same_attachment
                && read.request.diff.path == result.path
                && let Ok(file) = result.result
            {
                let (send, result) = oneshot::channel();
                let text = read.request.text;
                drop(tokio::task::spawn_blocking(move || {
                    let _ = send.send(decode_pair(&file.bytes, text));
                }));
                self.decode = Some(Decode {
                    key: read.key,
                    request: read.request,
                    result,
                });
            } else {
                self.finish(&read.key, &read.request, ImagePreview::Unavailable);
            }
        }
        if self.read.is_none()
            && self.decode.is_none()
            && self.retry.is_none_or(|deadline| deadline <= Instant::now())
        {
            self.retry = None;
            if let Some((key, entry)) = self
                .entries
                .iter_mut()
                .find(|(_, entry)| entry.preview == ImagePreview::Loading)
            {
                match client.read_repository_sides_owned(
                    entry.request.checkout.clone(),
                    entry.request.diff.clone(),
                ) {
                    Ok(id) => {
                        self.read = Some(Capture {
                            key: key.clone(),
                            request: Arc::clone(&entry.request),
                            id,
                        });
                    }
                    Err(FileConnectionIssue::Busy) => {
                        self.retry = Some(Instant::now() + BUSY_RETRY);
                    }
                    Err(_) => entry.preview = ImagePreview::Unavailable,
                }
            }
        }
        self.entries
            .iter()
            .map(|(key, entry)| {
                let preview = match (&entry.preview, entry.request.text) {
                    (ImagePreview::Loading, Some(_)) => ImagePreview::LoadingText,
                    (ImagePreview::Unavailable, Some(_)) => ImagePreview::TextUnavailable,
                    (preview, _) => preview.clone(),
                };
                (key.clone(), preview)
            })
            .collect()
    }

    fn current(&self, key: &ImageKey, request: &Arc<ImageRequest>) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.request, request))
    }

    fn finish(&mut self, key: &ImageKey, request: &Arc<ImageRequest>, result: ImagePreview) {
        if let Some(entry) = self.entries.get_mut(key)
            && Arc::ptr_eq(&entry.request, request)
        {
            entry.preview = result;
        }
    }

    fn complete_decode(&mut self, result: ImagePreview) {
        if let Some(decode) = self.decode.take() {
            self.finish(&decode.key, &decode.request, result);
        }
    }

    pub async fn wait_for_job(&mut self) {
        if let Some(decode) = &mut self.decode {
            let result = (&mut decode.result)
                .await
                .unwrap_or(ImagePreview::Unavailable);
            self.complete_decode(result);
        } else if let Some(deadline) = self.retry {
            tokio::time::sleep_until(deadline).await;
        } else {
            std::future::pending().await
        }
    }
}

fn decode_pair(bytes: &[u8], text: Option<TextComparison>) -> ImagePreview {
    let Some(pair) = RepositorySides::decode(bytes) else {
        return ImagePreview::Unavailable;
    };
    if let Some(text) = text {
        let [old, new] = [pair.old, pair.new].map(text_side);
        return ImagePreview::Text(Arc::new(LargeText {
            diff: repository_diff::prepare_large(old, new, text.ignore_whitespace),
        }));
    }
    ImagePreview::Ready([pair.old, pair.new].map(|side| match side {
        RepositorySide::Missing => ImageSide::Missing,
        RepositorySide::Unavailable => ImageSide::Unavailable,
        RepositorySide::Bytes(bytes) => {
            decode_repository_image(bytes).map_or(ImageSide::Unreadable, ImageSide::Ready)
        }
    }))
}

fn text_side(side: RepositorySide) -> DiffSide {
    match side {
        RepositorySide::Missing => DiffSide::Missing,
        RepositorySide::Unavailable => DiffSide::TooLarge,
        RepositorySide::Bytes(bytes) if bytes.contains(&0) => DiffSide::Binary,
        RepositorySide::Bytes(bytes) => {
            String::from_utf8(bytes).map_or(DiffSide::Binary, |text| DiffSide::Text { text })
        }
    }
}
