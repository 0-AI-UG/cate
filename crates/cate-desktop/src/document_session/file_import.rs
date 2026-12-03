use super::{DocumentTransportError, LocalDocumentSession, send_bulk};
use cate_client::{DocumentConnectionIssue, FileReadFailure, FileReadId};
use cate_protocol::{BulkHandle, Reply, RpcMethod, file_rpc as rpc};
use sha2::{Digest, Sha256};
use std::io;

#[derive(Default)]
pub(super) struct FileImports {
    active: bool,
    handle: Option<BulkHandle>,
}

impl FileImports {
    pub(super) fn prepared(&mut self, reply: &Reply) {
        if let Reply::Ok(value) = reply {
            self.handle = rpc::PrepareImport::decode_output(value.clone()).ok();
        }
    }
}

impl LocalDocumentSession {
    pub(crate) async fn capture_workspace_file(
        &mut self,
        path: rpc::FilePath,
        observed: Option<rpc::FileSourcePage>,
    ) -> Result<Vec<u8>, DocumentTransportError> {
        let attachment = self
            .file_generation
            .ok_or(cate_client::FileConnectionIssue::NotConnected)?;
        let read =
            self.read_file_owned_with_source(path.clone(), rpc::MAX_FILE_READ_BYTES, observed)?;
        let capture = Capture {
            session: self,
            read,
        };
        loop {
            if let Some(result) = capture.session.take_file_result_for(read) {
                if result.attachment != attachment || result.path != path {
                    return Err(DocumentConnectionIssue::MalformedReply.into());
                }
                return result.result.map(|content| content.bytes).map_err(
                    |failure| match failure {
                        FileReadFailure::Remote(error) => {
                            DocumentConnectionIssue::Remote(error).into()
                        }
                        _ => {
                            io::Error::other(format!("workspace file capture failed: {failure:?}"))
                                .into()
                        }
                    },
                );
            }
            capture.session.step().await?;
        }
    }

    pub(crate) async fn import_workspace_file(
        &mut self,
        destination: rpc::CreateEntryRequest,
        bytes: Vec<u8>,
        observed: Option<rpc::FileSourcePage>,
    ) -> Result<rpc::FilePath, DocumentTransportError> {
        let expected = destination.destination().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid import destination")
        })?;
        let length = bytes.len() as u64;
        if length > u64::from(rpc::MAX_FILE_READ_BYTES) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "file exceeds import limit").into(),
            );
        }
        self.release_file_import().await?;
        let operation = self
            .next_runtime_rpc
            .checked_add(1)
            .ok_or_else(|| io::Error::other("workspace import operation IDs exhausted"))?;
        let request = rpc::ImportFileRequest {
            operation,
            destination,
            observed,
            length,
            sha256: Sha256::digest(&bytes).into(),
        };
        self.file_imports.active = true;
        let mut import = Import { session: self };
        let outcome = import.publish(request, expected, bytes).await;
        // Release an incomplete upload as well as a consumed grant. A cleanup
        // error cannot change a confirmed destination receipt.
        let _ = import.session.release_file_import().await;
        outcome
    }

    async fn release_file_import(&mut self) -> Result<(), DocumentTransportError> {
        let Some(handle) = self.file_imports.handle.take() else {
            return Ok(());
        };
        // Preserve the grant if we cannot queue its release. Once queued, the
        // control session owns the request even if the caller stops waiting.
        let response = match self
            .cancel_abandoned_runtime_poll()
            .and_then(|()| self.queue_runtime_request::<rpc::Release>(&handle))
        {
            Ok(receiver) => receiver,
            Err(error) => {
                self.file_imports.handle = Some(handle);
                return Err(error);
            }
        };
        self.receive_runtime_reply::<rpc::Release>(response)
            .await
            .map(|_| ())
    }

    pub(super) fn queue_abandoned_file_import_release(
        &mut self,
    ) -> Result<(), DocumentTransportError> {
        if !self.file_imports.active
            && self.runtime_reply.is_none()
            && let Some(handle) = self.file_imports.handle.take()
        {
            self.queue_runtime_request::<rpc::Release>(&handle)?;
        }
        Ok(())
    }
}

struct Capture<'a> {
    session: &'a mut LocalDocumentSession,
    read: FileReadId,
}

impl Drop for Capture<'_> {
    fn drop(&mut self) {
        self.session.cancel_file_read(self.read);
    }
}

struct Import<'a> {
    session: &'a mut LocalDocumentSession,
}

impl Import<'_> {
    async fn publish(
        &mut self,
        request: rpc::ImportFileRequest,
        expected: rpc::FilePath,
        bytes: Vec<u8>,
    ) -> Result<rpc::FilePath, DocumentTransportError> {
        let endpoint = self.session.resources.clone().ok_or_else(disconnected)?;
        let declaration = self.session.declaration.clone().ok_or_else(disconnected)?;
        let handle = self
            .session
            .runtime_request::<rpc::PrepareImport>(&request)
            .await?;
        if handle.descriptor.id == 0
            || handle.descriptor.length != request.length
            || handle.descriptor.sha256 != request.sha256
        {
            return Err(DocumentConnectionIssue::MalformedReply.into());
        }
        let mut upload = send_bulk(
            endpoint,
            declaration,
            handle.clone(),
            io::Cursor::new(bytes),
            u64::from(rpc::MAX_FILE_READ_BYTES),
            |_| {},
        );
        loop {
            tokio::select! {
                biased;
                result = &mut upload => { result?; break; }
                result = self.session.step() => { result?; }
            }
        }
        let actual = self
            .session
            .runtime_request::<rpc::CommitImport>(&handle)
            .await?;
        if actual != expected {
            return Err(DocumentConnectionIssue::MalformedReply.into());
        }
        Ok(actual)
    }
}

impl Drop for Import<'_> {
    fn drop(&mut self) {
        self.session.file_imports.active = false;
    }
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "workspace import connection unavailable",
    )
}
