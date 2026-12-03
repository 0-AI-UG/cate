use crate::BrowserDataFailure;
use cate_protocol::{
    BulkDescriptor, BulkHandle, Message, Reply, RpcMethod,
    browser_data_rpc::{
        self as rpc, BrowserDownload, DownloadId, DownloadPoll, DownloadUpload, PageDriverLease,
    },
    document_rpc::ReleaseBulk,
};
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq)]
pub struct BrowserDownloadPayload {
    pub record: BrowserDownload,
    pub bytes: Vec<u8>,
}

pub enum BrowserDownloadTransfer {
    Read(BulkHandle),
    Upload { handle: BulkHandle, bytes: Vec<u8> },
    UploadFile(BulkHandle),
}

enum Operation {
    List,
    Open(BrowserDownload),
    Remove(DownloadId),
    Prepare(DownloadUpload, Option<Vec<u8>>),
    Commit(DownloadUpload, BulkHandle),
}

enum Request {
    Queued(Operation),
    Pending(u64, Operation),
    Reading(BrowserDownload, BulkHandle),
    Uploading(DownloadUpload, BulkHandle),
    RetiringGrant {
        id: u64,
        length: u64,
        sha256: [u8; 32],
    },
}

/// One explicit operation and one optional list poll on the current workspace
/// attachment. Cached records and completed bytes are scoped to that attachment.
#[derive(Default)]
pub struct DownloadConnection {
    attached: bool,
    next: u64,
    request: Option<Request>,
    release: Option<Message>,
    watching: bool,
    watch: Option<u64>,
    cursor: Option<String>,
    cancel: Option<u64>,
    entries: Option<Result<Vec<BrowserDownload>, BrowserDataFailure>>,
    payload: Option<Result<BrowserDownloadPayload, BrowserDataFailure>>,
    publication: Option<Result<BrowserDownload, BrowserDataFailure>>,
    removal: Option<Result<(), BrowserDataFailure>>,
}

impl DownloadConnection {
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.entries = None;
        self.release = None;
        self.watch = None;
        self.cursor = None;
        self.cancel = None;
        match self.request.take() {
            Some(Request::Queued(Operation::Open(_))) => {
                self.payload = Some(Err(BrowserDataFailure::NotSent));
            }
            Some(Request::Pending(_, Operation::Open(_)) | Request::Reading(_, _)) => {
                self.payload = Some(Err(BrowserDataFailure::Unknown));
            }
            Some(Request::Queued(Operation::Remove(_))) => {
                self.removal = Some(Err(BrowserDataFailure::NotSent));
            }
            Some(Request::Pending(_, Operation::Remove(_))) => {
                self.removal = Some(Err(BrowserDataFailure::Unknown));
            }
            Some(Request::Pending(_, Operation::Commit(_, _))) => {
                self.publication = Some(Err(BrowserDataFailure::Unknown));
            }
            Some(
                Request::Queued(Operation::Prepare(..) | Operation::Commit(..))
                | Request::Pending(_, Operation::Prepare(..))
                | Request::Uploading(..),
            ) => self.publication = Some(Err(BrowserDataFailure::NotSent)),
            _ => {}
        }
        if self.payload.as_ref().is_some_and(Result::is_ok) {
            self.payload = None;
        }
        if self.publication.as_ref().is_some_and(Result::is_ok) {
            self.publication = None;
        }
    }

    pub fn start_watch(&mut self) -> bool {
        if self.request.is_some()
            || (self.watching && self.entries.as_ref().is_none_or(Result::is_ok))
        {
            return false;
        }
        self.watching = true;
        self.entries = None;
        self.restart_watch();
        true
    }

    pub fn stop_watch(&mut self) {
        self.watching = false;
        self.restart_watch();
    }

    fn restart_watch(&mut self) {
        self.cursor = None;
        if let Some(id) = self.watch.take() {
            self.cancel = Some(id);
        }
    }

    pub fn refresh(&mut self) -> bool {
        if !self.attached || self.request.is_some() {
            return false;
        }
        if self.watching {
            self.restart_watch();
        } else {
            self.request = Some(Request::Queued(Operation::List));
        }
        self.entries = None;
        true
    }

    pub fn entries(&self) -> Option<Result<&[BrowserDownload], &BrowserDataFailure>> {
        self.entries.as_ref().map(|result| result.as_deref())
    }

    pub fn open(&mut self, id: &str) -> bool {
        self.open_bounded(id, rpc::MAX_BUFFERED_DOWNLOAD_BYTES)
    }

    pub fn open_file(&mut self, id: &str) -> bool {
        self.open_bounded(id, rpc::MAX_DOWNLOAD_BYTES)
    }

    fn open_bounded(&mut self, id: &str, max_bytes: u64) -> bool {
        if !self.attached || self.request.is_some() {
            return false;
        }
        let Some(record) = self
            .selected_record(id)
            .filter(|record| record.length <= max_bytes)
            .cloned()
        else {
            return false;
        };
        self.request = Some(Request::Queued(Operation::Open(record)));
        self.payload = None;
        true
    }

    pub fn remove(&mut self, id: &str) -> bool {
        if !self.attached
            || self.request.is_some()
            || self.removal.is_some()
            || self.selected_record(id).is_none()
        {
            return false;
        }
        self.request = Some(Request::Queued(Operation::Remove(DownloadId {
            id: id.into(),
        })));
        true
    }

    pub fn take_removal(&mut self) -> Option<Result<(), BrowserDataFailure>> {
        self.removal.take()
    }

    fn selected_record(&self, id: &str) -> Option<&BrowserDownload> {
        self.entries()
            .and_then(Result::ok)?
            .iter()
            .find(|record| record.id == id)
    }

    pub fn take_payload(&mut self) -> Option<Result<BrowserDownloadPayload, BrowserDataFailure>> {
        self.payload.take()
    }

    pub fn publish(&mut self, url: String, filename: String, bytes: Vec<u8>) -> bool {
        if bytes.len() as u64 > rpc::MAX_BUFFERED_DOWNLOAD_BYTES {
            return false;
        }
        let Some(mut draft) = self.upload_draft(url, filename, bytes.len() as u64, [0; 32]) else {
            return false;
        };
        draft.sha256 = Sha256::digest(&bytes).into();
        self.request = Some(Request::Queued(Operation::Prepare(draft, Some(bytes))));
        true
    }

    pub fn publish_file(
        &mut self,
        url: String,
        filename: String,
        length: u64,
        sha256: [u8; 32],
    ) -> bool {
        self.publish_file_with_lease(url, filename, length, sha256, None)
    }

    pub fn publish_file_with_lease(
        &mut self,
        url: String,
        filename: String,
        length: u64,
        sha256: [u8; 32],
        lease: Option<PageDriverLease>,
    ) -> bool {
        let Some(mut draft) = self.upload_draft(url, filename, length, sha256) else {
            return false;
        };
        draft.lease = lease;
        if !draft.valid() {
            return false;
        }
        self.request = Some(Request::Queued(Operation::Prepare(draft, None)));
        true
    }

    fn upload_draft(
        &self,
        url: String,
        filename: String,
        length: u64,
        sha256: [u8; 32],
    ) -> Option<DownloadUpload> {
        if !self.attached
            || self.request.is_some()
            || self.publication.is_some()
            || length > rpc::MAX_DOWNLOAD_BYTES
        {
            return None;
        }
        let draft = DownloadUpload {
            upload: self.next.checked_add(1)?,
            url,
            filename,
            length,
            sha256,
            lease: None,
        };
        draft.valid().then_some(draft)
    }

    pub fn awaiting_upload_file(&self) -> bool {
        matches!(
            self.request,
            Some(
                Request::Queued(Operation::Prepare(_, None))
                    | Request::Pending(_, Operation::Prepare(_, None))
            )
        )
    }

    pub fn take_publication(&mut self) -> Option<Result<BrowserDownload, BrowserDataFailure>> {
        self.publication.take()
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(release) = self.release.take() {
            return Some(release);
        }
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let operation = match self.request.take() {
            Some(Request::Queued(operation)) => operation,
            other => {
                self.request = other;
                return self.take_watch();
            }
        };
        if let Some(id) = self.next.checked_add(1)
            && let Ok(message) = match &operation {
                Operation::List => rpc::Downloads::request(id, &()),
                Operation::Open(record) => rpc::OpenDownload::request(
                    id,
                    &DownloadId {
                        id: record.id.clone(),
                    },
                ),
                Operation::Remove(target) => rpc::RemoveDownload::request(id, target),
                Operation::Prepare(draft, _) => rpc::PrepareDownload::request(id, draft),
                Operation::Commit(_, handle) => rpc::CommitDownload::request(id, handle),
            }
        {
            self.next = id;
            self.request = Some(Request::Pending(id, operation));
            Some(message)
        } else {
            self.fail(operation, BrowserDataFailure::NotSent);
            None
        }
    }

    fn take_watch(&mut self) -> Option<Message> {
        if !self.attached
            || !self.watching
            || self.watch.is_some()
            || self.entries.as_ref().is_some_and(Result::is_err)
        {
            return None;
        }
        let id = self.next.checked_add(1)?;
        let request = rpc::PollDownloads::request(
            id,
            &DownloadPoll {
                after: self.cursor.clone(),
            },
        )
        .ok()?;
        self.next = id;
        self.watch = Some(id);
        Some(request)
    }

    fn receive_watch(&mut self, reply: Reply) {
        let error = match reply {
            Reply::Ok(value) => match rpc::PollDownloads::decode_output(value) {
                Ok(Some(snapshot))
                    if snapshot.valid() && self.cursor.as_ref() != Some(&snapshot.cursor) =>
                {
                    self.cursor = Some(snapshot.cursor);
                    self.entries = Some(Ok(snapshot.downloads));
                    return;
                }
                Ok(None) if self.cursor.is_some() => return,
                _ => BrowserDataFailure::InvalidReply,
            },
            Reply::Error(error) => BrowserDataFailure::Remote(error),
        };
        self.entries = Some(Err(error));
    }

    /// Cancel before publication. An already-dispatched grant request
    /// remains routable so any ticket issued by the runtime can be released.
    pub fn cancel_transfer(&mut self) -> bool {
        let Some(request) = self.request.take() else {
            return false;
        };
        let result = Err(BrowserDataFailure::Cancelled);
        match request {
            Request::Queued(Operation::Open(_)) => self.payload = Some(result),
            Request::Pending(id, Operation::Open(record)) => {
                self.retire_grant(id, record.length, record.sha256);
                self.payload = Some(result);
            }
            Request::Reading(_, handle) => {
                self.release(handle);
                self.payload = Some(result);
            }
            Request::Queued(Operation::Prepare(..)) => {
                self.publication = Some(Err(BrowserDataFailure::Cancelled));
            }
            Request::Pending(id, Operation::Prepare(draft, _)) => {
                self.retire_grant(id, draft.length, draft.sha256);
                self.publication = Some(Err(BrowserDataFailure::Cancelled));
            }
            Request::Uploading(_, handle) | Request::Queued(Operation::Commit(_, handle)) => {
                self.release(handle);
                self.publication = Some(Err(BrowserDataFailure::Cancelled));
            }
            other => {
                self.request = Some(other);
                return false;
            }
        }
        true
    }

    fn retire_grant(&mut self, id: u64, length: u64, sha256: [u8; 32]) {
        self.request = Some(Request::RetiringGrant { id, length, sha256 });
    }

    fn take_retiring_grant(&mut self, id: u64) -> Option<(u64, [u8; 32])> {
        let Some(Request::RetiringGrant {
            id: pending,
            length,
            sha256,
        }) = self.request.as_ref()
        else {
            return None;
        };
        if *pending != id {
            return None;
        }
        let descriptor = (*length, *sha256);
        self.request = None;
        Some(descriptor)
    }

    pub fn receive(&mut self, id: u64, reply: Reply) -> Option<BrowserDownloadTransfer> {
        if self.watch == Some(id) {
            self.watch = None;
            self.receive_watch(reply);
            return None;
        }
        if let Some((length, sha256)) = self.take_retiring_grant(id) {
            if let Reply::Ok(value) = reply
                && let Ok(handle) = serde_json::from_value::<BulkHandle>(value)
                && matches_descriptor(&handle.descriptor, length, sha256)
            {
                self.release(handle);
            }
            return None;
        }
        let operation = self.pending(id)?;
        let value = match reply {
            Reply::Ok(value) => value,
            Reply::Error(error) => {
                self.fail(operation, BrowserDataFailure::Remote(error));
                return None;
            }
        };
        match operation {
            Operation::List => {
                self.entries = Some(
                    rpc::Downloads::decode_output(value)
                        .ok()
                        .filter(|records| rpc::valid_downloads(records))
                        .ok_or(BrowserDataFailure::InvalidReply),
                );
                None
            }
            Operation::Open(record) => match rpc::OpenDownload::decode_output(value) {
                Ok(handle)
                    if matches_descriptor(&handle.descriptor, record.length, record.sha256) =>
                {
                    self.request = Some(Request::Reading(record, handle.clone()));
                    Some(BrowserDownloadTransfer::Read(handle))
                }
                _ => {
                    self.payload = Some(Err(BrowserDataFailure::InvalidReply));
                    None
                }
            },
            Operation::Remove(target) => {
                if rpc::RemoveDownload::decode_output(value).is_err() {
                    self.fail(Operation::Remove(target), BrowserDataFailure::InvalidReply);
                    return None;
                }
                if let Some(Ok(records)) = &mut self.entries {
                    records.retain(|record| record.id != target.id);
                }
                if self.payload.as_ref().is_some_and(|payload| {
                    payload
                        .as_ref()
                        .is_ok_and(|payload| payload.record.id == target.id)
                }) {
                    self.payload = None;
                }
                self.restart_watch();
                self.removal = Some(Ok(()));
                None
            }
            Operation::Prepare(draft, bytes) => match rpc::PrepareDownload::decode_output(value) {
                Ok(handle)
                    if matches_descriptor(&handle.descriptor, draft.length, draft.sha256) =>
                {
                    self.request = Some(Request::Uploading(draft, handle.clone()));
                    Some(match bytes {
                        Some(bytes) => BrowserDownloadTransfer::Upload { handle, bytes },
                        None => BrowserDownloadTransfer::UploadFile(handle),
                    })
                }
                _ => {
                    self.publication = Some(Err(BrowserDataFailure::InvalidReply));
                    None
                }
            },
            Operation::Commit(draft, handle) => {
                self.restart_watch();
                self.entries = None;
                self.publication = Some(
                    rpc::CommitDownload::decode_output(value)
                        .ok()
                        .filter(|record| {
                            record.valid()
                                && record.url == draft.url
                                && record.filename == draft.filename
                                && record.length == draft.length
                                && record.sha256 == draft.sha256
                                && record.origin.as_ref() == draft.origin()
                        })
                        .ok_or(BrowserDataFailure::InvalidReply),
                );
                if self.publication.as_ref().is_some_and(Result::is_err) {
                    self.release(handle);
                }
                None
            }
        }
    }

    pub fn request_expired(&mut self, id: u64) {
        if self.watch == Some(id) {
            self.restart_watch();
            self.entries = Some(Err(BrowserDataFailure::Unknown));
            return;
        }
        if self.take_retiring_grant(id).is_some() {
            return;
        }
        if let Some(operation) = self.pending(id) {
            let failure = if matches!(operation, Operation::Prepare(..)) {
                BrowserDataFailure::NotSent
            } else {
                BrowserDataFailure::Unknown
            };
            self.fail(operation, failure);
        }
    }

    /// Bytes are supplied only after the transport has verified the digest.
    pub fn downloaded(&mut self, bytes: Option<Vec<u8>>) {
        let Some(record) = self.finish_read() else {
            return;
        };
        self.payload = Some(match bytes {
            Some(bytes) if bytes.len() as u64 == record.length => {
                Ok(BrowserDownloadPayload { record, bytes })
            }
            Some(_) => Err(BrowserDataFailure::InvalidReply),
            None => Err(BrowserDataFailure::Unknown),
        });
    }

    /// A native owner finished a direct-to-file transfer and owns its result.
    pub fn saved(&mut self) {
        self.finish_read();
    }

    fn finish_read(&mut self) -> Option<BrowserDownload> {
        let request = self.request.take()?;
        let Request::Reading(record, handle) = request else {
            self.request = Some(request);
            return None;
        };
        self.release(handle);
        Some(record)
    }

    pub fn uploaded(&mut self, sent: Option<u64>) {
        let Some(request) = self.request.take() else {
            return;
        };
        let Request::Uploading(draft, handle) = request else {
            self.request = Some(request);
            return;
        };
        if sent == Some(draft.length) {
            self.request = Some(Request::Queued(Operation::Commit(draft, handle)));
        } else {
            self.release(handle);
            self.publication = Some(Err(BrowserDataFailure::NotSent));
        }
    }

    fn release(&mut self, handle: BulkHandle) {
        // The workspace bulk registry shares the owner-scoped release RPC.
        if let Some(id) = self.next.checked_add(1)
            && let Ok(message) = ReleaseBulk::request(id, &handle)
        {
            self.next = id;
            self.release = Some(message);
        }
    }

    fn pending(&mut self, id: u64) -> Option<Operation> {
        let request = self.request.take()?;
        match request {
            Request::Pending(expected, operation) if expected == id => Some(operation),
            other => {
                self.request = Some(other);
                None
            }
        }
    }

    fn fail(&mut self, operation: Operation, error: BrowserDataFailure) {
        match operation {
            Operation::List => self.entries = Some(Err(error)),
            Operation::Open(_) => self.payload = Some(Err(error)),
            Operation::Remove(_) => {
                self.restart_watch();
                self.entries = None;
                self.removal = Some(Err(error));
            }
            Operation::Prepare(..) => self.publication = Some(Err(error)),
            Operation::Commit(_, handle) => {
                self.restart_watch();
                self.entries = None;
                self.publication = Some(Err(error));
                self.release(handle);
            }
        }
    }
}

fn matches_descriptor(descriptor: &BulkDescriptor, length: u64, sha256: [u8; 32]) -> bool {
    descriptor.id > 0 && descriptor.length == length && descriptor.sha256 == sha256
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::BulkTicket;

    #[test]
    fn download_handle_must_match_the_selected_record_and_is_released_after_use() {
        let mut connection = DownloadConnection::default();
        connection.attach();
        let record = BrowserDownload {
            id: "a".repeat(32),
            url: "https://example.test/download".into(),
            filename: "artifact.bin".into(),
            length: 7,
            sha256: [7; 32],
            completed_at: 1,
            origin: None,
        };
        assert!(connection.refresh());
        let Some(Message::Request { id, .. }) = connection.take_request() else {
            panic!("expected the list request");
        };
        connection.receive(id, rpc::Downloads::reply(&vec![record.clone()]).unwrap());

        let mut handle = BulkHandle {
            ticket: BulkTicket::from_bytes([1; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length: record.length,
                sha256: [9; 32],
            },
        };
        assert!(connection.open(&record.id));
        let Some(Message::Request { id, .. }) = connection.take_request() else {
            panic!("expected the open request");
        };
        let mismatched = rpc::OpenDownload::reply(&handle).unwrap();
        assert!(connection.receive(id, mismatched).is_none());
        assert_eq!(
            connection.take_payload(),
            Some(Err(BrowserDataFailure::InvalidReply))
        );

        assert!(connection.open(&record.id));
        let Some(Message::Request { id, .. }) = connection.take_request() else {
            panic!("expected a fresh open request");
        };
        handle.descriptor.sha256 = record.sha256;
        assert!(matches!(
            connection.receive(id, rpc::OpenDownload::reply(&handle).unwrap()),
            Some(BrowserDownloadTransfer::Read(received)) if received == handle
        ));
        connection.downloaded(None);
        assert_eq!(
            connection.take_payload(),
            Some(Err(BrowserDataFailure::Unknown))
        );
        assert_eq!(
            connection.take_request(),
            Some(ReleaseBulk::request(id + 1, &handle).unwrap())
        );
    }

    #[test]
    fn publication_requires_completed_transfer_and_never_replays_a_commit_after_disconnect() {
        fn begin(connection: &mut DownloadConnection) -> BulkHandle {
            assert!(connection.publish(
                "https://example.test/download".into(),
                "artifact.bin".into(),
                vec![3, 5, 7],
            ));
            let Some(Message::Request { id, method, params }) = connection.take_request() else {
                panic!("expected the prepare request");
            };
            assert_eq!(method, rpc::PREPARE_DOWNLOAD);
            let draft = rpc::PrepareDownload::decode_params(params).unwrap();
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([1; 16]),
                descriptor: BulkDescriptor {
                    id: 42,
                    length: draft.length,
                    sha256: draft.sha256,
                },
            };
            assert!(
                matches!(connection.receive(id, rpc::PrepareDownload::reply(&handle).unwrap()),
                Some(BrowserDownloadTransfer::Upload { handle: received, bytes })
                    if received == handle && bytes == [3, 5, 7])
            );
            handle
        }

        let mut connection = DownloadConnection::default();
        connection.attach();
        let handle = begin(&mut connection);
        connection.uploaded(None);
        assert_eq!(
            connection.take_publication(),
            Some(Err(BrowserDataFailure::NotSent))
        );
        let Some(Message::Request { method, params, .. }) = connection.take_request() else {
            panic!("expected the release request");
        };
        assert_eq!(method, ReleaseBulk::SPEC.name);
        assert_eq!(ReleaseBulk::decode_params(params).unwrap(), handle);
        assert!(connection.take_request().is_none());

        let handle = begin(&mut connection);
        connection.uploaded(Some(handle.descriptor.length));
        let Some(Message::Request { method, params, .. }) = connection.take_request() else {
            panic!("expected the commit request");
        };
        assert_eq!(method, rpc::COMMIT_DOWNLOAD);
        assert_eq!(rpc::CommitDownload::decode_params(params).unwrap(), handle);
        assert!(!connection.cancel_transfer());
        connection.connection_lost();
        connection.attach();
        assert_eq!(
            connection.take_publication(),
            Some(Err(BrowserDataFailure::Unknown))
        );
        assert!(connection.take_request().is_none());
    }

    #[test]
    fn removal_acknowledgement_retires_an_older_download_snapshot() {
        let mut connection = DownloadConnection::default();
        connection.attach();
        assert!(connection.start_watch());
        let record = BrowserDownload {
            id: "a".repeat(32),
            url: "https://example.test/download".into(),
            filename: "artifact.bin".into(),
            length: 7,
            sha256: [7; 32],
            completed_at: 1,
            origin: None,
        };
        let initial = rpc::DownloadSnapshot {
            cursor: "b".repeat(64),
            downloads: vec![record.clone()],
        };
        let Some(Message::Request { id, .. }) = connection.take_request() else {
            panic!("expected initial poll");
        };
        connection.receive(
            id,
            rpc::PollDownloads::reply(&Some(initial.clone())).unwrap(),
        );
        let Some(Message::Request {
            id: watch, params, ..
        }) = connection.take_request()
        else {
            panic!("expected change poll");
        };
        assert_eq!(
            rpc::PollDownloads::decode_params(params).unwrap().after,
            Some(initial.cursor)
        );
        assert!(connection.remove(&record.id));
        let Some(Message::Request { id: removal, .. }) = connection.take_request() else {
            panic!("expected removal request");
        };
        connection.receive(removal, rpc::RemoveDownload::reply(&()).unwrap());
        let stale = rpc::DownloadSnapshot {
            cursor: "c".repeat(64),
            downloads: vec![record],
        };
        connection.receive(watch, rpc::PollDownloads::reply(&Some(stale)).unwrap());
        assert!(connection.entries().unwrap().unwrap().is_empty());
        assert_eq!(
            connection.take_request(),
            Some(Message::Cancel { id: watch })
        );
        let Some(Message::Request { id, method, params }) = connection.take_request() else {
            panic!("expected fresh initial poll");
        };
        assert_eq!(method, rpc::POLL_DOWNLOADS);
        assert!(
            rpc::PollDownloads::decode_params(params)
                .unwrap()
                .after
                .is_none()
        );
        connection.stop_watch();
        assert_eq!(connection.take_request(), Some(Message::Cancel { id }));
        assert!(connection.take_request().is_none());
    }

    #[test]
    fn cancelling_a_pending_upload_reclaims_its_late_grant_without_starting_a_transfer() {
        let mut connection = DownloadConnection::default();
        connection.attach();
        assert!(connection.publish(
            "https://example.test/file".into(),
            "source.bin".into(),
            vec![7]
        ));
        let Some(Message::Request { id, params, .. }) = connection.take_request() else {
            panic!("expected upload preparation");
        };
        let draft = rpc::PrepareDownload::decode_params(params).unwrap();
        assert!(connection.cancel_transfer());
        assert!(!connection.cancel_transfer());
        assert_eq!(
            connection.take_publication(),
            Some(Err(BrowserDataFailure::Cancelled))
        );
        assert!(!connection.publish(
            "https://example.test/file".into(),
            "next.bin".into(),
            vec![9]
        ));
        let handle = BulkHandle {
            ticket: BulkTicket::from_bytes([6; 16]),
            descriptor: BulkDescriptor {
                id: 14,
                length: draft.length,
                sha256: draft.sha256,
            },
        };
        assert!(
            connection
                .receive(id, rpc::PrepareDownload::reply(&handle).unwrap())
                .is_none()
        );

        let Some(Message::Request { method, params, .. }) = connection.take_request() else {
            panic!("expected release of the cancelled grant");
        };
        assert_eq!(method, ReleaseBulk::SPEC.name);
        assert_eq!(ReleaseBulk::decode_params(params).unwrap(), handle);
        assert!(connection.take_request().is_none());
        assert!(connection.publish(
            "https://example.test/file".into(),
            "next.bin".into(),
            vec![9]
        ));
    }
}
