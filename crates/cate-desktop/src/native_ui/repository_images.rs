use super::super::editor_preview_resources::decode_repository_image;
use cate_client::{FileAttachment, FileConnectionIssue, FileReadId};
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        DiffRequest, RepositoryImagePair, RepositoryImageSide, RepositoryRevision,
        WorktreeRepositorySelection, WorktreeWatchCursor,
    },
};
use gpui_kit::RenderImage;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

const BUSY_RETRY: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::native_ui) enum ImagePatch {
    Comparison,
    Staged,
    Working,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum ImageSide {
    Missing,
    Unavailable,
    Ready(Arc<RenderImage>),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) enum ImagePreview {
    Loading,
    Ready([ImageSide; 2]),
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
}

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
                drop(tokio::task::spawn_blocking(move || {
                    let _ = send.send(decode_pair(&file.bytes));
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
                match client.read_repository_images_owned(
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
            .map(|(key, entry)| (key.clone(), entry.preview.clone()))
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

fn decode_pair(bytes: &[u8]) -> ImagePreview {
    let Some(pair) = RepositoryImagePair::decode(bytes) else {
        return ImagePreview::Unavailable;
    };
    ImagePreview::Ready([pair.old, pair.new].map(|side| match side {
        RepositoryImageSide::Missing => ImageSide::Missing,
        RepositoryImageSide::Unavailable => ImageSide::Unavailable,
        RepositoryImageSide::Bytes(bytes) => {
            decode_repository_image(bytes).map_or(ImageSide::Unavailable, ImageSide::Ready)
        }
    }))
}
