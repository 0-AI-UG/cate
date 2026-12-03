use cate_protocol::{
    BulkHandle, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{
        self as rpc, FileHandoff, FilePath, FilePdfCaptureRequest, FileReadRequest, FileSourcePage,
        HandoffFileReadRequest, RepositoryImageReadRequest, WorktreeFileReadRequest,
    },
    repository_rpc::{DiffRequest, MAX_REPOSITORY_IMAGE_BULK_BYTES, WorktreeRepositorySelection},
};
use sha2::{Digest, Sha256};
use std::{error::Error, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileReadId(u64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileConnectionIssue {
    NotConnected,
    Busy,
    InvalidRequest,
    IdExhausted,
    MalformedReply,
    CorruptContent,
    SinkRequired,
    DeadlineExceeded,
    Remote(RpcError),
}
impl fmt::Display for FileConnectionIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for FileConnectionIssue {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileReadFailure {
    Remote(RpcError),
    Download,
    Cancelled,
    Disconnected,
    Deadline,
}
/// Verified content only. This is an immutable capture, not a live editor buffer.
/// Contents deliberately have no Debug implementation.
pub struct FileBytes {
    pub bytes: Vec<u8>,
    pub sha256: [u8; 32],
}
pub struct FileReadResult {
    pub attachment: FileAttachment,
    pub read: FileReadId,
    pub path: FilePath,
    pub result: Result<FileBytes, FileReadFailure>,
}
pub struct FileOutbound {
    pub connection: FileAttachment,
    pub message: Message,
}
#[derive(Clone, PartialEq, Eq)]
pub struct FileBulkFetch {
    pub connection: FileAttachment,
    pub read: FileReadId,
    pub handle: BulkHandle,
    max_bytes: u32,
    requires_sink: bool,
}
impl FileBulkFetch {
    pub fn max_bytes(&self) -> u32 {
        self.max_bytes
    }
    pub fn requires_sink(&self) -> bool {
        self.requires_sink
    }
}
enum ReadRequest {
    File(FileReadRequest),
    Worktree(WorktreeFileReadRequest),
    Handoff(HandoffFileReadRequest),
    RepositoryImages(RepositoryImageReadRequest),
    Pdf(FilePdfCaptureRequest),
}
impl ReadRequest {
    fn id(&self) -> u64 {
        match self {
            Self::File(request) => request.read,
            Self::Worktree(request) => request.read,
            Self::Handoff(request) => request.read,
            Self::RepositoryImages(request) => request.read,
            Self::Pdf(request) => request.id,
        }
    }
    fn into_path(self) -> FilePath {
        match self {
            Self::File(request) => request.path,
            Self::Worktree(request) => request.path,
            Self::Handoff(request) => request.proof.path,
            Self::RepositoryImages(request) => request.diff.path,
            Self::Pdf(request) => request.path,
        }
    }
    fn valid(&self) -> bool {
        match self {
            Self::File(request) => request.valid(),
            Self::Worktree(request) => request.valid(),
            Self::Handoff(request) => request.valid(),
            Self::RepositoryImages(request) => request.valid(),
            Self::Pdf(request) => request.valid(),
        }
    }
    fn max_bytes(&self) -> u32 {
        match self {
            Self::File(request) => request.max_bytes,
            Self::Worktree(request) => request.max_bytes,
            Self::Handoff(request) => request.max_bytes,
            Self::RepositoryImages(_) => MAX_REPOSITORY_IMAGE_BULK_BYTES,
            Self::Pdf(_) => rpc::MAX_FILE_PDF_CAPTURE_BYTES,
        }
    }
}
struct Read {
    request: ReadRequest,
    attempts: u8,
    discard: bool,
    retired: bool,
    fetch: Option<(FileBulkFetch, bool)>,
}
struct Cleanup {
    handle: BulkHandle,
    attempts: u8,
}
#[derive(Clone, Copy)]
enum Pending {
    Read,
    Release,
}
/// Pure connection-scoped read ownership. Time, native paths and transfer I/O
/// belong to adapters. Reads are never journaled or replayed after reconnect.
#[derive(Default)]
pub struct FileConnection {
    generation: u64,
    attachment: Option<FileAttachment>,
    next_read: u64,
    next_rpc: u64,
    active: Option<Read>,
    cleanup: Option<Cleanup>,
    pending: Option<(u64, Pending)>,
    cancellations: Vec<u64>,
    result: Option<FileReadResult>,
}
impl FileConnection {
    pub fn attachment(&self) -> Option<FileAttachment> {
        self.attachment
    }
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }
    pub fn take_result(&mut self) -> Option<FileReadResult> {
        self.result.take()
    }
    /// Consume a shared-lane capture only when its owner still expects it.
    pub fn take_result_for(&mut self, read: FileReadId) -> Option<FileReadResult> {
        if self
            .result
            .as_ref()
            .is_some_and(|result| result.read == read)
        {
            self.take_result()
        } else {
            None
        }
    }
    pub fn attach(&mut self) -> Result<FileAttachment, FileConnectionIssue> {
        if let Some(previous) = self.attachment {
            self.connection_lost(previous);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(FileConnectionIssue::IdExhausted)?;
        let attachment = FileAttachment(self.generation);
        self.attachment = Some(attachment);
        self.next_rpc = 0;
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: FileAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        if self.active.is_some() {
            self.finish(Err(FileReadFailure::Disconnected));
        }
        if self
            .result
            .as_ref()
            .is_some_and(|result| result.result.is_ok())
        {
            self.result = None;
        }
        self.attachment = None;
        self.pending = None;
        self.cleanup = None;
        self.cancellations.clear();
    }
    pub fn read(
        &mut self,
        path: FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.start_file_read(path, max_bytes, None)
    }
    fn start_file_read(
        &mut self,
        path: FilePath,
        max_bytes: u32,
        observed: Option<FileSourcePage>,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.start_read(|read| {
            ReadRequest::File(FileReadRequest {
                read,
                path,
                max_bytes,
                observed,
            })
        })
    }
    fn start_read(
        &mut self,
        request: impl FnOnce(u64) -> ReadRequest,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.attachment.is_none() {
            return Err(FileConnectionIssue::NotConnected);
        }
        if self.active.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        let id = self
            .next_read
            .checked_add(1)
            .ok_or(FileConnectionIssue::IdExhausted)?;
        let request = request(id);
        if !request.valid() {
            return Err(FileConnectionIssue::InvalidRequest);
        }
        self.next_read = id;
        self.result = None;
        self.active = Some(Read {
            request,
            attempts: 0,
            discard: false,
            retired: false,
            fetch: None,
        });
        Ok(FileReadId(id))
    }
    /// Start a capture without displacing another consumer's unread receipt.
    pub fn read_owned(
        &mut self,
        path: FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        self.read_owned_with_source(path, max_bytes, None)
    }

    pub fn read_worktree_owned(
        &mut self,
        checkout: WorktreeRepositorySelection,
        path: FilePath,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.result.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        self.start_read(|read| {
            ReadRequest::Worktree(WorktreeFileReadRequest {
                read,
                checkout,
                path,
                max_bytes,
            })
        })
    }

    pub fn read_handoff_owned(
        &mut self,
        proof: FileHandoff,
        max_bytes: u32,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.result.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        self.start_read(|read| {
            ReadRequest::Handoff(HandoffFileReadRequest {
                read,
                proof,
                max_bytes,
            })
        })
    }

    pub fn read_repository_images_owned(
        &mut self,
        checkout: Option<WorktreeRepositorySelection>,
        diff: DiffRequest,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.result.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        self.start_read(|read| {
            ReadRequest::RepositoryImages(RepositoryImageReadRequest {
                read,
                checkout,
                diff,
            })
        })
    }

    /// Start an owned capture, preserving its observed directory page on retries.
    pub fn read_owned_with_source(
        &mut self,
        path: FilePath,
        max_bytes: u32,
        observed: Option<FileSourcePage>,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.result.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        self.start_file_read(path, max_bytes, observed)
    }

    /// Capture the exact listed PDF for an adapter-owned transfer sink.
    pub fn read_pdf_owned(
        &mut self,
        path: FilePath,
        observed: FileSourcePage,
    ) -> Result<FileReadId, FileConnectionIssue> {
        if self.result.is_some() {
            return Err(FileConnectionIssue::Busy);
        }
        self.start_read(|id| ReadRequest::Pdf(FilePdfCaptureRequest { id, path, observed }))
    }

    /// Retire this exact owner intent. In-flight tickets still release normally.
    pub fn cancel_read(&mut self, id: FileReadId) -> bool {
        if self.take_result_for(id).is_some() {
            return true;
        }
        let Some(read) = self
            .active
            .as_mut()
            .filter(|read| read.request.id() == id.0)
        else {
            return false;
        };
        read.retired = true;
        self.cancel()
    }
    /// A pending read keeps resolving until its ticket can be released. Cancel
    /// does not abandon an unknown capture or publish its eventual content.
    pub fn cancel(&mut self) -> bool {
        let Some(read) = &mut self.active else {
            return false;
        };
        read.discard = true;
        if read.fetch.is_some() || read.attempts == 0 {
            self.finish(Err(FileReadFailure::Cancelled));
        }
        true
    }
    fn retire_active_read(&mut self) -> Option<Read> {
        let mut read = self.active.take()?;
        if let Some((fetch, _)) = read.fetch.take() {
            self.cleanup = Some(Cleanup {
                handle: fetch.handle,
                attempts: 0,
            });
        }
        Some(read)
    }
    fn finish(&mut self, result: Result<FileBytes, FileReadFailure>) {
        let Some(read) = self.retire_active_read() else {
            return;
        };
        if !read.retired {
            self.result = Some(FileReadResult {
                attachment: self.attachment.expect("active read attachment"),
                read: FileReadId(read.request.id()),
                path: read.request.into_path(),
                result,
            });
        }
    }
    pub fn take_requests(&mut self) -> Result<Vec<FileOutbound>, FileConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(vec![]);
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.pending.is_none() {
            let id = self
                .next_rpc
                .checked_add(1)
                .ok_or(FileConnectionIssue::IdExhausted)?;
            let request = if let Some(cleanup) = &mut self.cleanup {
                if cleanup.attempts >= 3 {
                    return Err(FileConnectionIssue::DeadlineExceeded);
                }
                cleanup.attempts += 1;
                Some((rpc::Release::request(id, &cleanup.handle), Pending::Release))
            } else if let Some(read) = &mut self.active {
                if read.fetch.is_none() {
                    if read.attempts >= 3 {
                        return Err(FileConnectionIssue::DeadlineExceeded);
                    }
                    read.attempts += 1;
                    let request = match &read.request {
                        ReadRequest::File(request) => rpc::Read::request(id, request),
                        ReadRequest::Worktree(request) => rpc::ReadWorktree::request(id, request),
                        ReadRequest::Handoff(request) => rpc::ReadHandoff::request(id, request),
                        ReadRequest::RepositoryImages(request) => {
                            rpc::ReadRepositoryImages::request(id, request)
                        }
                        ReadRequest::Pdf(request) => rpc::CapturePdf::request(id, request),
                    };
                    Some((request, Pending::Read))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((request, pending)) = request {
                messages.push(request.map_err(|_| FileConnectionIssue::MalformedReply)?);
                self.next_rpc = id;
                self.pending = Some((id, pending));
            }
        }
        Ok(messages
            .into_iter()
            .map(|message| FileOutbound {
                connection,
                message,
            })
            .collect())
    }
    fn retry(&mut self, pending: Pending) -> Result<(), FileConnectionIssue> {
        let attempts = match pending {
            Pending::Read => self.active.as_ref().expect("pending read").attempts,
            Pending::Release => self.cleanup.as_ref().expect("pending cleanup").attempts,
        };
        if attempts >= 3 {
            if matches!(pending, Pending::Read) {
                self.finish(Err(FileReadFailure::Deadline));
            }
            return Err(FileConnectionIssue::DeadlineExceeded);
        }
        Ok(())
    }
    pub fn request_expired(
        &mut self,
        connection: FileAttachment,
        id: u64,
    ) -> Result<(), FileConnectionIssue> {
        if self.attachment == Some(connection)
            && self.pending.is_some_and(|(pending, _)| pending == id)
        {
            let (_, pending) = self.pending.take().expect("matched pending request");
            self.cancellations.push(id);
            self.retry(pending)?;
        }
        Ok(())
    }
    pub fn receive(
        &mut self,
        connection: FileAttachment,
        message: Message,
    ) -> Result<(), FileConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(FileConnectionIssue::MalformedReply);
        };
        if !self.pending.is_some_and(|(pending, _)| pending == id) {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(FileConnectionIssue::MalformedReply)
            };
        }
        let (_, pending) = self.pending.take().expect("matched response");
        let value = match reply {
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
                ) =>
            {
                return self.retry(pending);
            }
            Reply::Error(error) => {
                if matches!(pending, Pending::Read) {
                    let cancelled = self.active.as_ref().expect("pending read").discard;
                    self.finish(Err(if cancelled {
                        FileReadFailure::Cancelled
                    } else {
                        FileReadFailure::Remote(error)
                    }));
                    return Ok(());
                }
                return Err(FileConnectionIssue::Remote(error));
            }
            Reply::Ok(value) => value,
        };
        match pending {
            Pending::Release => {
                rpc::Release::decode_output(value)
                    .map_err(|_| FileConnectionIssue::MalformedReply)?;
                self.cleanup = None;
            }
            Pending::Read => {
                let read = self.active.as_mut().expect("pending read");
                let requires_sink = matches!(&read.request, ReadRequest::Pdf(_));
                let handle = match &read.request {
                    ReadRequest::File(_) => rpc::Read::decode_output(value),
                    ReadRequest::Worktree(_) => rpc::ReadWorktree::decode_output(value),
                    ReadRequest::Handoff(_) => rpc::ReadHandoff::decode_output(value),
                    ReadRequest::RepositoryImages(_) => {
                        rpc::ReadRepositoryImages::decode_output(value)
                    }
                    ReadRequest::Pdf(_) => rpc::CapturePdf::decode_output(value),
                }
                .map_err(|_| FileConnectionIssue::MalformedReply)?;
                let max_bytes = read.request.max_bytes();
                if handle.descriptor.id == 0
                    || handle.descriptor.length > u64::from(max_bytes)
                    || (requires_sink && handle.descriptor.length < 5)
                {
                    return Err(FileConnectionIssue::MalformedReply);
                }
                read.fetch = Some((
                    FileBulkFetch {
                        connection,
                        read: FileReadId(read.request.id()),
                        handle,
                        max_bytes,
                        requires_sink,
                    },
                    false,
                ));
                if read.discard {
                    self.finish(Err(FileReadFailure::Cancelled));
                }
            }
        }
        Ok(())
    }
    pub fn take_bulk_fetch(&mut self) -> Option<FileBulkFetch> {
        let (fetch, taken) = self.active.as_mut()?.fetch.as_mut()?;
        if *taken {
            return None;
        }
        *taken = true;
        Some(fetch.clone())
    }
    pub fn is_bulk_fetch_current(&self, fetch: &FileBulkFetch) -> bool {
        self.attachment == Some(fetch.connection)
            && self.active.as_ref().is_some_and(|read| {
                !read.discard
                    && read
                        .fetch
                        .as_ref()
                        .is_some_and(|(current, taken)| *taken && current == fetch)
            })
    }
    pub fn complete_bulk_fetch(
        &mut self,
        fetch: &FileBulkFetch,
        bytes: Vec<u8>,
    ) -> Result<bool, FileConnectionIssue> {
        if !self.is_bulk_fetch_current(fetch) {
            return Ok(false);
        }
        if fetch.requires_sink() {
            return Err(FileConnectionIssue::SinkRequired);
        }
        if bytes.len() as u64 != fetch.handle.descriptor.length
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != fetch.handle.descriptor.sha256
        {
            return Err(FileConnectionIssue::CorruptContent);
        }
        self.finish(Ok(FileBytes {
            bytes,
            sha256: fetch.handle.descriptor.sha256,
        }));
        Ok(true)
    }
    /// Complete a transfer whose length and digest the adapter verified at its
    /// own sink. Releases the exact fetch without publishing a buffered result.
    pub fn complete_bulk_fetch_to_sink(&mut self, fetch: &FileBulkFetch) -> bool {
        self.is_bulk_fetch_current(fetch) && self.retire_active_read().is_some()
    }
    pub fn fail_bulk_fetch(&mut self, fetch: &FileBulkFetch) {
        if self.is_bulk_fetch_current(fetch) {
            self.finish(Err(FileReadFailure::Download));
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn listed_capture_retries_keep_the_exact_page_and_stop_on_detach() {
        let mut connection = FileConnection::default();
        let attachment = connection.attach().unwrap();
        let path = FilePath::UnixBytes(b"report.pdf".to_vec());
        let page = FileSourcePage {
            listing: 7,
            page: 3,
        };
        let read = connection
            .read_owned_with_source(path.clone(), 10, Some(page))
            .unwrap();
        let effects = connection.take_requests().unwrap();
        let [
            FileOutbound {
                message: Message::Request { id, method, params },
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected a file read request");
        };
        assert_eq!(method, rpc::READ);
        let request = rpc::Read::decode_params(params.clone()).unwrap();
        assert_eq!(request.observed, Some(page));
        assert_eq!(request.path, path);
        connection.request_expired(attachment, *id).unwrap();
        let effects = connection.take_requests().unwrap();
        assert_eq!(effects.len(), 2);
        assert!(
            matches!(&effects[0].message, Message::Cancel { id: cancelled } if cancelled == id)
        );
        assert!(matches!(
            &effects[1].message,
            Message::Request { id: newer, method, params: retry }
                if newer > id && method == rpc::READ && retry == params
        ));

        connection.connection_lost(attachment);
        let result = connection.take_result_for(read).unwrap();
        assert!(matches!(result.result, Err(FileReadFailure::Disconnected)));
        connection.attach().unwrap();
        assert!(connection.take_requests().unwrap().is_empty());
    }

    #[test]
    fn shared_read_tokens_preserve_other_receipts_and_retire_only_their_own_result() {
        let mut connection = FileConnection::default();
        connection.attach().unwrap();
        let path = FilePath::Utf8("fixture".into());
        let first = connection.read_owned(path.clone(), 10).unwrap();
        connection.finish(Ok(FileBytes {
            bytes: b"bytes".to_vec(),
            sha256: [1; 32],
        }));
        assert!(
            connection
                .take_result_for(FileReadId(first.0 + 1))
                .is_none()
        );
        assert!(!connection.cancel_read(FileReadId(first.0 + 1)));
        assert_eq!(
            connection.read_owned(path.clone(), 10),
            Err(FileConnectionIssue::Busy)
        );
        assert_eq!(
            connection
                .take_result_for(first)
                .unwrap()
                .result
                .unwrap()
                .bytes,
            b"bytes"
        );

        let second = connection.read_owned(path.clone(), 10).unwrap();
        assert!(!connection.take_requests().unwrap().is_empty());
        assert!(connection.cancel_read(second));
        connection.finish(Err(FileReadFailure::Cancelled));
        assert!(connection.take_result_for(second).is_none());
        assert!(connection.read_owned(path, 10).is_ok());
    }

    #[test]
    fn sink_completion_releases_only_the_current_fetch_without_a_buffered_result() {
        fn fetch(connection: &mut FileConnection, handle: &BulkHandle) -> FileBulkFetch {
            connection
                .read_owned(FilePath::Utf8("fixture.pdf".into()), 3)
                .unwrap();
            let requests = connection.take_requests().unwrap();
            let [
                FileOutbound {
                    connection: attachment,
                    message: Message::Request { id, method, .. },
                },
            ] = requests.as_slice()
            else {
                panic!("expected a file read request");
            };
            assert_eq!(method, rpc::READ);
            connection
                .receive(
                    *attachment,
                    Message::Response {
                        id: *id,
                        reply: rpc::Read::reply(handle).unwrap(),
                    },
                )
                .unwrap();
            connection.take_bulk_fetch().unwrap()
        }

        let handle = BulkHandle {
            ticket: cate_protocol::BulkTicket::from_bytes([8; 16]),
            descriptor: cate_protocol::BulkDescriptor {
                id: 1,
                length: 3,
                sha256: Sha256::digest(b"raw").into(),
            },
        };
        let mut connection = FileConnection::default();
        connection.attach().unwrap();
        let previous = fetch(&mut connection, &handle);
        let attachment = connection.attach().unwrap();
        assert!(matches!(
            connection.take_result_for(previous.read).unwrap().result,
            Err(FileReadFailure::Disconnected)
        ));
        let current = fetch(&mut connection, &handle);
        assert!(!connection.complete_bulk_fetch_to_sink(&previous));
        assert!(connection.is_bulk_fetch_current(&current));
        assert!(connection.complete_bulk_fetch_to_sink(&current));
        assert!(!connection.complete_bulk_fetch_to_sink(&current));
        assert!(!connection.busy());
        assert!(connection.take_result().is_none());

        let requests = connection.take_requests().unwrap();
        let [
            FileOutbound {
                connection: released_from,
                message: Message::Request { method, params, .. },
            },
        ] = requests.as_slice()
        else {
            panic!("expected a file release request");
        };
        assert_eq!(*released_from, attachment);
        assert_eq!(method, rpc::RELEASE);
        assert_eq!(rpc::Release::decode_params(params.clone()).unwrap(), handle);
    }
}
