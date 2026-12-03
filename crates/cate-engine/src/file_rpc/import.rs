use super::{FileService, create_entry_error, error, output, resource_error};
use crate::{BulkPublication, BulkResourceError, TextBufferError, workspace::native_path};
use cate_protocol::{BulkHandle, Reply, RpcErrorCode, file_rpc as rpc};
use std::{
    io,
    path::{Component, PathBuf},
};

pub(super) struct ImportGrant {
    request: rpc::ImportFileRequest,
    destination: rpc::FilePath,
    native: PathBuf,
    observed_parent: Option<(u64, u64)>,
    handle: BulkHandle,
    publication: Option<BulkPublication>,
    receipt: Option<Reply>,
}

impl FileService {
    pub(super) async fn prepare_import(&self, request: rpc::ImportFileRequest) -> Reply {
        let Some(bulk) = &self.bulk else {
            return admission_required();
        };
        if request.length > u64::from(rpc::MAX_FILE_READ_BYTES) {
            return error(
                RpcErrorCode::ResourceExhausted,
                "import exceeds the byte limit",
            );
        }
        let Some(destination) = request.destination() else {
            return error(RpcErrorCode::InvalidRequest, "invalid import request");
        };
        let native = match native_path(destination.clone()) {
            Ok(path)
                if path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))) =>
            {
                path
            }
            _ => return error(RpcErrorCode::InvalidRequest, "invalid import destination"),
        };
        let Ok(mut grant) = self.imports.try_lock() else {
            return busy();
        };
        let publisher = bulk.publisher();
        if let Some(current) = grant.as_ref() {
            let active = publisher.available(&current.handle);
            if request.operation <= current.request.operation {
                if current.request == request && (active || current.receipt.is_some()) {
                    return output::<rpc::PrepareImport>(&current.handle);
                }
                return error(RpcErrorCode::Conflict, "import operation already used");
            }
            if active {
                return busy();
            }
        }
        let observed_parent = if let Some(observed) = request.observed {
            let parent = request.destination.parent.clone();
            match self
                .file_work(move |listings, _| {
                    listings.import_destination_identity(&parent, observed)
                })
                .await
            {
                Ok(Ok(identity)) => Some(identity),
                Ok(Err(reply)) | Err(reply) => return reply,
            }
        } else {
            None
        };
        let capture = match publisher.capture() {
            Ok(capture) => capture,
            Err(failure) => return resource_error(failure),
        };
        let publication = match capture.reserve_upload(request.length, request.sha256).await {
            Ok(publication) => publication,
            Err(failure) => return resource_error(failure),
        };
        let handle = publication.handle().clone();
        let reply = output::<rpc::PrepareImport>(&handle);
        *grant = Some(ImportGrant {
            request,
            destination,
            native,
            observed_parent,
            handle,
            publication: Some(publication),
            receipt: None,
        });
        reply
    }

    pub(super) async fn commit_import(&self, handle: BulkHandle) -> Reply {
        let Some(bulk) = &self.bulk else {
            return admission_required();
        };
        let Ok(mut grant) = self.imports.clone().try_lock_owned() else {
            return busy();
        };
        let Some(current) = grant.as_ref().filter(|current| current.handle == handle) else {
            return missing();
        };
        if let Some(receipt) = &current.receipt {
            return receipt.clone();
        }
        let uploaded = match bulk.publisher().uploaded(&handle) {
            Ok(uploaded) => uploaded,
            Err(BulkResourceError::Busy) => {
                return error(RpcErrorCode::Conflict, "import upload is incomplete");
            }
            Err(_) => return missing(),
        };
        let files = self.owner.text_buffers();
        // Keep the grant and charged upload with the task until actual owner
        // completion, even when the requesting RPC is cancelled.
        tokio::spawn(async move {
            let current = grant.as_mut().expect("checked import grant");
            let result = files
                .import_file(current.native.clone(), uploaded, current.observed_parent)
                .await;
            if matches!(result, Err(TextBufferError::Busy)) {
                return busy();
            }
            let reply = match result {
                Ok(()) => output::<rpc::CommitImport>(&current.destination),
                Err(failure) => import_error(failure),
            };
            current.receipt = Some(reply.clone());
            drop(current.publication.take());
            reply
        })
        .await
        .unwrap_or_else(|_| error(RpcErrorCode::Internal, "import worker unavailable"))
    }
}

fn admission_required() -> Reply {
    error(
        RpcErrorCode::Unauthorized,
        "workspace device admission required",
    )
}

fn busy() -> Reply {
    error(
        RpcErrorCode::Conflict,
        "another import operation is pending",
    )
}

fn missing() -> Reply {
    error(
        RpcErrorCode::Gone,
        "import grant unavailable to this control owner",
    )
}

fn import_error(failure: TextBufferError) -> Reply {
    match failure {
        TextBufferError::Io(io::ErrorKind::Other) => error(
            RpcErrorCode::Internal,
            "import publication could not be confirmed. Check the destination",
        ),
        TextBufferError::Io(kind) => create_entry_error(io::Error::from(kind)),
        TextBufferError::Conflict | TextBufferError::PendingSave | TextBufferError::Dirty => error(
            RpcErrorCode::Conflict,
            "import destination has retained text work",
        ),
        TextBufferError::Gone | TextBufferError::Closed => {
            error(RpcErrorCode::Gone, "import destination unavailable")
        }
        TextBufferError::Capacity => error(
            RpcErrorCode::ResourceExhausted,
            "import worker capacity unavailable",
        ),
        _ => error(
            RpcErrorCode::Internal,
            "import publication could not be confirmed",
        ),
    }
}
