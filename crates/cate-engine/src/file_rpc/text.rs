use super::*;
use crate::{
    TextBufferError as E, TextConflictResolution, text_buffers::RelocationSource,
    workspace::native_path,
};
use cate_model::{TextActorId, TextError};
use cate_protocol::file_rpc::text as wire;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub(super) fn actor(client: &crate::LocalClient) -> Option<TextActorId> {
    let mut hash = Sha256::new();
    hash.update(b"cate-connected-text-actor-v1\0");
    hash.update(client.device_id().as_bytes());
    let hash = hash.finalize();
    TextActorId::new(hash[..16].try_into().expect("fixed digest prefix")).ok()
}
fn invalid() -> Reply {
    error(
        RpcErrorCode::InvalidRequest,
        "invalid connected text request",
    )
}
fn text_error(failure: E) -> Reply {
    let (code, message) = match failure {
        E::Io(kind) => return read_error(io::Error::from(kind)),
        E::Gone | E::Closed => (RpcErrorCode::Gone, "text buffer unavailable"),
        E::Busy => (RpcErrorCode::Conflict, "text owner busy"),
        E::Conflict | E::Text(TextError::Stale | TextError::ActorCollision) => {
            (RpcErrorCode::Conflict, "text observation changed")
        }
        E::Dirty => (RpcErrorCode::Conflict, "text buffer has unsaved changes"),
        E::ReadOnly => (
            RpcErrorCode::Unauthorized,
            "the file is not UTF-8 text and opens read-only",
        ),
        E::MergeOverlap => (RpcErrorCode::Conflict, "draft and disk edits overlap"),
        E::MergeBaseUnavailable => (RpcErrorCode::Conflict, "merge base unavailable"),
        E::Text(TextError::UndoConflict) => {
            (RpcErrorCode::Conflict, "change cannot be safely reversed")
        }
        E::PendingSave => (RpcErrorCode::Conflict, "text buffer has a pending save"),
        E::Capacity | E::Text(TextError::Limit) => {
            (RpcErrorCode::ResourceExhausted, "text budget exhausted")
        }
        E::InvalidUtf8 | E::Text(TextError::InvalidEdit) => return invalid(),
        E::Storage => (
            RpcErrorCode::Internal,
            "text persistence blocked or uncertain",
        ),
        _ => (RpcErrorCode::Internal, "text operation failed"),
    };
    error(code, message)
}
fn reply<M: RpcMethod>(result: Result<M::Output, E>) -> Reply {
    match result {
        Ok(value) => output::<M>(&value),
        Err(failure) => text_error(failure),
    }
}
fn relocation_error(failure: E) -> Reply {
    let E::Io(kind) = failure else {
        return text_error(failure);
    };
    let (code, message) = match kind {
        io::ErrorKind::InvalidInput => (RpcErrorCode::InvalidRequest, "invalid entry path"),
        io::ErrorKind::AlreadyExists => (
            RpcErrorCode::Conflict,
            cate_protocol::file_rpc::ENTRY_OCCUPIED,
        ),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            (RpcErrorCode::Gone, "entry source or parent unavailable")
        }
        io::ErrorKind::PermissionDenied => (RpcErrorCode::Unauthorized, "entry relocation denied"),
        io::ErrorKind::Interrupted => (RpcErrorCode::Conflict, "entry source or parent changed"),
        io::ErrorKind::CrossesDevices | io::ErrorKind::Unsupported => (
            RpcErrorCode::Incompatible,
            "native entry relocation unavailable",
        ),
        _ => (
            RpcErrorCode::Internal,
            "entry relocation could not be completed",
        ),
    };
    error(code, message)
}

fn removal_error(failure: E) -> Reply {
    let E::Io(kind) = failure else {
        return text_error(failure);
    };
    let (code, message) = match kind {
        io::ErrorKind::InvalidInput => (RpcErrorCode::InvalidRequest, "invalid entry path"),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            (RpcErrorCode::Gone, "entry or parent unavailable")
        }
        io::ErrorKind::PermissionDenied => (RpcErrorCode::Unauthorized, "entry deletion denied"),
        io::ErrorKind::Interrupted => (RpcErrorCode::Conflict, "entry or parent changed"),
        _ => (
            RpcErrorCode::Internal,
            "entry deletion could not be completed",
        ),
    };
    error(code, message)
}

fn relocation_paths(
    paths: Option<(rpc::FilePath, rpc::FilePath)>,
) -> Option<(PathBuf, PathBuf, rpc::FilePath)> {
    let (source, destination) = paths?;
    let source = native_path(source).ok()?;
    let target = native_path(destination.clone()).ok()?;
    (source != target).then_some((source, target, destination))
}

impl FileService {
    async fn relocation_source(
        &self,
        parent: rpc::FilePath,
        name: rpc::FilePath,
        observed: Option<rpc::FileSourcePage>,
        symlink: bool,
    ) -> Result<Option<RelocationSource>, Reply> {
        let Some(page) = observed else {
            return Ok(None);
        };
        self.file_work(move |listings, _| listings.relocation_source(&parent, &name, page, symlink))
            .await?
            .map(Some)
    }

    pub(super) async fn text_call(&self, call: rpc::Call) -> Reply {
        let (Some(bulk), Some(actor)) = (&self.bulk, self.text_actor) else {
            return error(
                RpcErrorCode::Unauthorized,
                "workspace device admission required",
            );
        };
        let files = self.owner.text_buffers();
        match call {
            rpc::Call::RenameEntry(request) => {
                let Some((source, target, destination)) = relocation_paths(request.paths()) else {
                    return error(RpcErrorCode::InvalidRequest, "invalid entry path");
                };
                let observation = match self
                    .relocation_source(request.parent, request.name, request.observed, false)
                    .await
                {
                    Ok(observation) => observation,
                    Err(failure) => return failure,
                };
                match files.rename_entry(source, target, observation).await {
                    Ok(()) => output::<rpc::RenameEntry>(&destination),
                    Err(failure) => relocation_error(failure),
                }
            }
            rpc::Call::MoveEntry(request) => {
                let Some((source, target, destination)) = relocation_paths(request.paths()) else {
                    return error(RpcErrorCode::InvalidRequest, "invalid entry path");
                };
                let observation = match self
                    .relocation_source(
                        request.source.parent,
                        request.source.name,
                        request.observed,
                        false,
                    )
                    .await
                {
                    Ok(observation) => observation,
                    Err(failure) => return failure,
                };
                match files.move_entry(source, target, observation).await {
                    Ok(()) => output::<rpc::MoveEntry>(&destination),
                    Err(failure) => relocation_error(failure),
                }
            }
            rpc::Call::RemoveEntry(request) => {
                let Some((path, source)) = request
                    .path()
                    .and_then(|path| Some((path.clone(), native_path(path).ok()?)))
                else {
                    return error(RpcErrorCode::InvalidRequest, "invalid entry path");
                };
                let observation = match self
                    .relocation_source(
                        request.entry.parent,
                        request.entry.name,
                        request.observed,
                        true,
                    )
                    .await
                {
                    Ok(observation) => observation,
                    Err(failure) => return failure,
                };
                match files.remove_entry(source, observation).await {
                    Ok(()) => output::<rpc::RemoveEntry>(&path),
                    Err(failure) => removal_error(failure),
                }
            }
            rpc::Call::ListText(request) => reply::<rpc::ListText>(files.catalog(request).await),
            rpc::Call::OpenText(request) if request.path.within_limit() => {
                let path = match native_path(request.path) {
                    Ok(path) => path,
                    Err(error) => return read_error(error),
                };
                reply::<rpc::OpenText>(files.open_snapshot(path).await.map(|s| s.wire_head()))
            }
            rpc::Call::OpenHandoffText(proof) if proof.valid() => reply::<rpc::OpenHandoffText>(
                files
                    .open_handoff_snapshot(proof)
                    .await
                    .map(|s| s.wire_head()),
            ),
            rpc::Call::OpenWorktreeText(request) if request.valid() => {
                match crate::repository::open_worktree_text(&self.trust, files, request).await {
                    Ok(result) => reply::<rpc::OpenWorktreeText>(result),
                    Err(failure) => Reply::Error(failure),
                }
            }
            rpc::Call::TextHead(request) => reply::<rpc::TextHead>(
                files
                    .heads()
                    .borrow()
                    .get(&request.buffer)
                    .cloned()
                    .ok_or(E::Gone),
            ),
            rpc::Call::WatchText(request) => self.watch_text(request).await,
            rpc::Call::CaptureText(request) => self.capture_text(bulk, request).await,
            rpc::Call::EditText(request) if request.valid() => reply::<rpc::EditText>(
                files
                    .edit_connected(request.buffer, actor, request.edit)
                    .await
                    .map(|s| s.wire_head()),
            ),
            rpc::Call::ReplaceText(request) if request.valid() => reply::<rpc::ReplaceText>(
                files
                    .replace_connected(request.buffer, actor, request.replace)
                    .await
                    .map(|s| s.wire_head()),
            ),
            rpc::Call::InvertText(request) if request.valid() => reply::<rpc::InvertText>(
                files
                    .invert_connected(request.buffer, actor, request.inverse)
                    .await
                    .map(|s| s.wire_head()),
            ),
            rpc::Call::RefreshText(request) => reply::<rpc::RefreshText>(
                files.refresh(request.buffer).await.map(|s| s.wire_head()),
            ),
            rpc::Call::ResolveText(request) if request.valid() => {
                let resolution = match request.resolution {
                    wire::Resolution::Reload => TextConflictResolution::Reload,
                    wire::Resolution::Keep => TextConflictResolution::Keep,
                    wire::Resolution::Merged(text) => TextConflictResolution::Merged(text),
                    wire::Resolution::ThreeWayMerge => TextConflictResolution::ThreeWayMerge,
                };
                reply::<rpc::ResolveText>(
                    files
                        .resolve(
                            request.buffer,
                            request.expected,
                            request.external,
                            resolution,
                        )
                        .await
                        .map(|s| s.wire_head()),
                )
            }
            rpc::Call::PrepareTextSave(request) if request.valid() => {
                reply::<rpc::PrepareTextSave>(
                    files
                        .prepare_observed_save(request)
                        .await
                        .map(|saved| saved.wire_info()),
                )
            }
            rpc::Call::SaveText(request) if request.operation != 0 => {
                reply::<rpc::SaveText>(files.save(request.buffer, request.operation).await.map(
                    |saved| wire::Saved {
                        info: saved.info.wire_info(),
                        head: saved.snapshot.wire_head(),
                    },
                ))
            }
            rpc::Call::ReconcileTextSave(request) if request.operation != 0 => {
                reply::<rpc::ReconcileTextSave>(
                    files
                        .reconcile_save(request.buffer, request.operation)
                        .await
                        .map(|saved| wire::Saved {
                            info: saved.info.wire_info(),
                            head: saved.snapshot.wire_head(),
                        }),
                )
            }
            rpc::Call::CloseText(request) if request.expected.valid() => reply::<rpc::CloseText>(
                files
                    .close(request.buffer, request.expected)
                    .await
                    .map(|()| true),
            ),
            _ => invalid(),
        }
    }

    async fn watch_text(&self, request: wire::Watch) -> Reply {
        if request
            .after
            .as_ref()
            .is_some_and(|head| !head.valid_for(request.buffer))
        {
            return invalid();
        }
        let Ok(_slot) = self.text_watch.try_acquire() else {
            return error(RpcErrorCode::Conflict, "too many pending text watches");
        };
        let mut heads = self.owner.text_buffers().heads();
        let change = async {
            loop {
                {
                    let current = heads.borrow_and_update();
                    let Some(head) = current.get(&request.buffer) else {
                        return Err(E::Gone);
                    };
                    if Some(head) != request.after.as_ref() {
                        return Ok(wire::WatchReply::Changed(Box::new(head.clone())));
                    }
                }
                heads.changed().await.map_err(|_| E::Closed)?;
            }
        };
        reply::<rpc::WatchText>(
            tokio::time::timeout(std::time::Duration::from_secs(2), change)
                .await
                .unwrap_or(Ok(wire::WatchReply::Unchanged)),
        )
    }

    async fn capture_text(&self, bulk: &BulkSession, request: wire::Buffer) -> Reply {
        let Ok(mut retained) = self.text_capture.try_lock() else {
            return error(RpcErrorCode::Conflict, "another text capture is pending");
        };
        let capture = match bulk.publisher().capture() {
            Ok(capture) => capture,
            Err(failure) => return resource_error(failure),
        };
        let snapshot = match self.owner.text_buffers().snapshot(request.buffer).await {
            Ok(snapshot) => snapshot,
            Err(failure) => return text_error(failure),
        };
        let publisher = bulk.publisher();
        match capture
            .work(move || {
                let head = snapshot.wire_head();
                let mut bytes = snapshot.text.text.into_bytes();
                if let Some(external) = snapshot.external {
                    bytes.extend_from_slice(external.as_bytes());
                }
                publisher
                    .publish_owned(bytes)
                    .map(|publication| (head, publication))
            })
            .await
        {
            Ok(Ok((head, publication))) => {
                let result = wire::Capture {
                    head,
                    content: publication.handle().clone(),
                };
                *retained = Some(publication);
                output::<rpc::CaptureText>(&result)
            }
            Ok(Err(failure)) | Err(failure) => resource_error(failure),
        }
    }
}
