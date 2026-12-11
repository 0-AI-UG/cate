use super::{DocumentTransportError, LocalDocumentSession, download_to};
use cate_client::DocumentConnectionIssue;
use cate_protocol::{
    RpcError, RpcErrorCode,
    browser_data_rpc::{
        FileUploadPath, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES, PrepareFileUpload,
    },
    browser_host::{MAX_PAGE_FILE_NAME_BYTES, MAX_PAGE_FILES_BYTES},
    document_rpc::ReleaseBulk,
};
use std::{io, path::Path};

impl LocalDocumentSession {
    /// Fetch only the bytes the live workspace runtime grants for this upload.
    pub(crate) async fn read_browser_upload_files(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>, DocumentTransportError> {
        if !(1..=MAX_UPLOAD_FILES).contains(&paths.len()) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid upload file count").into(),
            );
        }
        let endpoint = self.resources.clone().ok_or_else(unavailable)?;
        let declaration = self.declaration.clone().ok_or_else(unavailable)?;
        let mut files = Vec::with_capacity(paths.len());
        let mut remaining = MAX_PAGE_FILES_BYTES as u64;
        for path in paths {
            let grant = self
                .runtime_request::<PrepareFileUpload>(&FileUploadPath { path: path.clone() })
                .await
                .map_err(|error| upload_error(path, error))?;
            if grant.size != grant.handle.descriptor.length
                || grant.size > remaining.min(MAX_UPLOAD_FILE_BYTES)
                || !(1..=MAX_PAGE_FILE_NAME_BYTES).contains(&grant.name.len())
            {
                let _ = self.runtime_request::<ReleaseBulk>(&grant.handle).await;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the workspace upload exceeds the Browser file limits",
                )
                .into());
            }
            let bytes = download_to(
                endpoint.clone(),
                declaration.clone(),
                grant.handle,
                Vec::new(),
                grant.size,
                |_| {},
            )
            .await?;
            remaining -= grant.size;
            files.push((grant.name, bytes));
        }
        Ok(files)
    }
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "workspace upload is unavailable",
    )
}

fn upload_error(path: &str, error: DocumentTransportError) -> DocumentTransportError {
    if matches!(
        &error,
        DocumentTransportError::Controller(DocumentConnectionIssue::Remote(RpcError {
            code: RpcErrorCode::Unauthorized,
            message,
        })) if message == "uploads are limited to workspace files"
    ) {
        let file = Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(path);
        return io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{file} is outside the files this workspace can read"),
        )
        .into();
    }
    error
}
