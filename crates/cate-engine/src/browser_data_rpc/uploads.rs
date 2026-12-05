//! `browserData.prepareFileUpload`: a page driver asks for a workspace file to
//! fill a page's file input (`cate browser upload`). The runtime reads it
//! through the confined workspace directory and grants its bytes once; paths
//! outside the workspace, directories and absent files are refused without
//! naming the native path.
use super::{BrowserData, failure};
use crate::{BulkPublication, BulkSession};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_data_rpc::{self as rpc, FileUpload, FileUploadPath},
};
use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

pub(super) struct UploadSession {
    bulk: Option<Arc<BulkSession>>,
    read: Mutex<Option<BulkPublication>>,
}

impl UploadSession {
    pub(super) fn new(bulk: Option<Arc<BulkSession>>) -> Self {
        Self {
            bulk,
            read: Mutex::default(),
        }
    }

    pub(super) async fn prepare(&self, data: &BrowserData, request: FileUploadPath) -> Reply {
        if !request.valid() {
            return failure(RpcErrorCode::InvalidRequest, "invalid upload path");
        }
        let workspace = data.endpoint.paths().workspace().to_path_buf();
        let Some(relative) = workspace_relative(&workspace, Path::new(&request.path)) else {
            return failure(
                RpcErrorCode::Unauthorized,
                "uploads are limited to workspace files",
            );
        };
        let Some(bulk) = &self.bulk else {
            return failure(RpcErrorCode::Gone, "file transfer is unavailable");
        };
        let Ok(mut read) = self.read.try_lock() else {
            return failure(RpcErrorCode::Conflict, "another upload is pending");
        };
        let Ok(capture) = bulk.publisher().capture() else {
            return failure(RpcErrorCode::Gone, "file transfer is unavailable");
        };
        let name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file")
            .to_owned();
        let size = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let measured = size.clone();
        match capture
            .publish_bytes(move || {
                let directory = ConfinedDirectory::open(&workspace).map_err(|_| unavailable())?;
                let bytes = directory
                    .read(&relative, rpc::MAX_UPLOAD_FILE_BYTES as usize)
                    .map_err(read_error)?;
                measured.store(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
                Ok(bytes)
            })
            .await
        {
            Ok(Ok(publication)) => {
                let reply = rpc::PrepareFileUpload::reply(&FileUpload {
                    name,
                    size: size.load(std::sync::atomic::Ordering::Relaxed),
                    handle: publication.handle().clone(),
                })
                .unwrap_or_else(|_| failure(RpcErrorCode::Internal, "invalid upload grant"));
                *read = Some(publication);
                reply
            }
            Ok(Err(error)) => Reply::Error(error),
            Err(_) => failure(RpcErrorCode::Gone, "file transfer is unavailable"),
        }
    }
}

/// `path` as plain components below the workspace, or `None` when it names
/// anything outside it.
fn workspace_relative(workspace: &Path, path: &Path) -> Option<PathBuf> {
    let relative = if path.is_absolute() {
        path.strip_prefix(workspace).ok()?
    } else {
        path
    };
    let mut plain = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => plain.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!plain.as_os_str().is_empty()).then_some(plain)
}

fn unavailable() -> RpcError {
    RpcError {
        code: RpcErrorCode::Gone,
        message: "the workspace is unavailable".into(),
    }
}

fn read_error(error: io::Error) -> RpcError {
    let (code, message) = match error.kind() {
        io::ErrorKind::NotFound => (RpcErrorCode::Gone, "the file does not exist"),
        io::ErrorKind::PermissionDenied => (RpcErrorCode::Unauthorized, "the file is not readable"),
        io::ErrorKind::FileTooLarge => (
            RpcErrorCode::ResourceExhausted,
            "the file is larger than 16 MiB",
        ),
        _ => (
            RpcErrorCode::InvalidRequest,
            "the path is not a regular file",
        ),
    };
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_paths_stay_inside_the_workspace() {
        let root = Path::new("/w/project");
        assert_eq!(
            workspace_relative(root, Path::new("a/b.pdf")),
            Some(PathBuf::from("a/b.pdf"))
        );
        assert_eq!(
            workspace_relative(root, Path::new("/w/project/./b.pdf")),
            Some(PathBuf::from("b.pdf"))
        );
        for outside in [
            "/w/other/b.pdf",
            "../b.pdf",
            "a/../../b.pdf",
            "/w/project",
            ".",
        ] {
            assert_eq!(
                workspace_relative(root, Path::new(outside)),
                None,
                "{outside}"
            );
        }
    }
}
