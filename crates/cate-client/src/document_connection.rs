use crate::{
    DocumentProjection, LayoutHistoryDirection, LocalEditId, ProjectionError, WindowDocks,
};
use cate_model::{Batch, ClientId, Operation};
use cate_protocol::{
    BulkHandle, DocumentCommandError, DocumentFeedFailure, DocumentFeedItem, DocumentPollReply,
    DocumentPollRequest, DocumentResumeRequest, DocumentResumeState, DocumentResumed,
    DocumentRpcResult, DocumentSubscribed, DocumentSubscriptionRequest, DocumentUploadRequest,
    Message, OperationKey, Reply, RpcError, RpcErrorCode, RpcMethod, document_rpc as rpc,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    fmt,
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentConnectionId(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentConnectionState {
    Disconnected,
    Synchronizing,
    Live,
    Blocked,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentConnectionIssue {
    NotReady,
    Remote(RpcError),
    Domain(DocumentCommandError),
    Projection(ProjectionError),
    Feed(DocumentFeedFailure),
    MalformedReply,
    RequestTooLarge,
    IdExhausted,
    DeadlineExpired,
}
impl fmt::Display for DocumentConnectionIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl Error for DocumentConnectionIssue {}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentOutbound {
    pub connection: DocumentConnectionId,
    pub message: Message,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentBulkKind {
    Snapshot,
    Resume,
    Poll { after: u64, cursor: u64 },
}
/// Adapter effect: fetch the immutable bytes on a separately admitted stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentBulkFetch {
    pub connection: DocumentConnectionId,
    pub subscription: u64,
    pub kind: DocumentBulkKind,
    pub handle: BulkHandle,
}
/// Adapter effect. Debug output omits the mutation payload.
#[derive(Clone, PartialEq, Eq)]
pub struct DocumentBulkUpload {
    pub connection: DocumentConnectionId,
    pub upload: u64,
    pub handle: BulkHandle,
    pub bytes: Arc<[u8]>,
}
impl fmt::Debug for DocumentBulkUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentBulkUpload")
            .field("connection", &self.connection)
            .field("upload", &self.upload)
            .field("handle", &self.handle)
            .field("length", &self.bytes.len())
            .finish()
    }
}
enum UploadPhase {
    Preparing,
    Transferring(bool),
    Applying,
}
struct Upload {
    request: DocumentUploadRequest,
    key: OperationKey,
    bytes: Arc<[u8]>,
    handle: Option<BulkHandle>,
    phase: UploadPhase,
}
enum Pending {
    Subscribe(u64),
    Resume(u64),
    Poll { subscription: u64, after: u64 },
    Apply { key: OperationKey, uploaded: bool },
    PrepareUpload(u64),
    Unsubscribe,
    Release,
}
struct Feed {
    id: u64,
    cursor: u64,
}

/// Pure document connection state. The adapter supplies negotiated transports,
/// deadlines and decoded messages; it must route outbound generation tags to
/// their matching transport. There is no UI, timer, native I/O or engine link.
pub struct DocumentConnection {
    client: ClientId,
    projection: Option<DocumentProjection>,
    /// The saved window layouts, until there is a document to arrange.
    arranging: Option<WindowDocks>,
    generation: u64,
    attached: bool,
    state: DocumentConnectionState,
    issue: Option<DocumentConnectionIssue>,
    next_rpc: u64,
    next_subscription: u64,
    subscribing: Option<u64>,
    try_resume: bool,
    feed: Option<Feed>,
    pending: BTreeMap<u64, Pending>,
    cancellations: Vec<u64>,
    closing: Option<u64>,
    fetching: Option<(DocumentBulkFetch, bool)>,
    releasing: VecDeque<BulkHandle>,
    next_upload: u64,
    upload: Option<Upload>,
}
impl DocumentConnection {
    /// Restore only document recovery state. Connection generations, RPC IDs,
    /// feed cursors and bulk tickets never survive a process restart.
    pub fn restore(
        client: ClientId,
        scope: &str,
        bytes: &[u8],
    ) -> Result<Self, DocumentConnectionIssue> {
        let projection = DocumentProjection::restore(client.clone(), scope, bytes)
            .map_err(DocumentConnectionIssue::Projection)?;
        let mut connection = Self::new(client);
        connection.projection = Some(projection);
        Ok(connection)
    }
    pub fn checkpoint(&self, scope: &str) -> Result<Vec<u8>, DocumentConnectionIssue> {
        self.projection
            .as_ref()
            .ok_or(DocumentConnectionIssue::NotReady)?
            .checkpoint(scope)
            .map_err(DocumentConnectionIssue::Projection)
    }
    pub fn new(client: ClientId) -> Self {
        Self {
            client,
            projection: None,
            arranging: None,
            generation: 0,
            attached: false,
            state: DocumentConnectionState::Disconnected,
            issue: None,
            next_rpc: 0,
            next_subscription: 0,
            subscribing: None,
            try_resume: false,
            feed: None,
            pending: BTreeMap::new(),
            cancellations: vec![],
            closing: None,
            fetching: None,
            releasing: VecDeque::new(),
            next_upload: 0,
            upload: None,
        }
    }
    pub fn state(&self) -> DocumentConnectionState {
        self.state
    }
    pub fn issue(&self) -> Option<&DocumentConnectionIssue> {
        self.issue.as_ref()
    }
    pub fn clear_issue(&mut self) {
        self.issue = None;
    }
    pub fn projection(&self) -> Option<&DocumentProjection> {
        self.projection.as_ref()
    }
    /// The operation-client identity this connection's edits carry.
    pub fn client(&self) -> &ClientId {
        &self.client
    }
    /// See `DocumentProjection::arrange_windows`; waits for the first document.
    pub fn arrange_windows(&mut self, saved: WindowDocks) {
        match &mut self.projection {
            Some(projection) => projection.arrange_windows(saved),
            None => self.arranging = Some(saved),
        }
    }
    /// See `DocumentProjection::edit_window`.
    pub fn edit_window(&mut self, operation: &Operation) -> bool {
        self.projection
            .as_mut()
            .is_some_and(|projection| projection.edit_window(operation))
    }
    pub fn submit(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.projection
            .as_mut()
            .ok_or(DocumentConnectionIssue::NotReady)?
            .submit(batch)
            .map_err(DocumentConnectionIssue::Projection)
    }
    /// See `DocumentProjection::submit_held`.
    pub fn submit_held(&mut self, batch: Batch) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.projection
            .as_mut()
            .ok_or(DocumentConnectionIssue::NotReady)?
            .submit_held(batch)
            .map_err(DocumentConnectionIssue::Projection)
    }
    pub fn submit_layout_history(
        &mut self,
        direction: LayoutHistoryDirection,
    ) -> Result<LocalEditId, DocumentConnectionIssue> {
        self.projection
            .as_mut()
            .ok_or(DocumentConnectionIssue::NotReady)?
            .submit_layout_history(direction)
            .map_err(DocumentConnectionIssue::Projection)
    }
    pub fn take_expired_layout_edit(&mut self) -> Option<LocalEditId> {
        self.projection.as_mut()?.take_expired_layout_edit()
    }
    pub fn withdraw(&mut self, id: LocalEditId) -> Result<(), DocumentConnectionIssue> {
        self.projection
            .as_mut()
            .ok_or(DocumentConnectionIssue::NotReady)?
            .withdraw(id)
            .map_err(DocumentConnectionIssue::Projection)
    }

    /// Call after establishing a new negotiated transport. A validated snapshot
    /// or history catch-up makes document state live. Preserve all edits.
    pub fn attach(&mut self) -> Result<DocumentConnectionId, DocumentConnectionIssue> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(DocumentConnectionIssue::IdExhausted)?;
        if let Some(projection) = &mut self.projection {
            projection.release_held();
        }
        self.attached = true;
        self.try_resume = self.projection.is_some();
        self.next_rpc = 0;
        self.next_subscription = 0;
        self.pending.clear();
        self.cancellations.clear();
        self.closing = None;
        self.fetching = None;
        self.releasing.clear();
        self.upload = None;
        self.next_upload = 0;
        self.feed = None;
        self.subscribing = None;
        self.state = DocumentConnectionState::Synchronizing;
        Ok(DocumentConnectionId(self.generation))
    }
    pub fn connection_lost(&mut self, connection: DocumentConnectionId) {
        if !self.attached || connection.0 != self.generation {
            return;
        }
        self.attached = false;
        self.pending.clear();
        self.cancellations.clear();
        self.closing = None;
        self.fetching = None;
        self.releasing.clear();
        self.upload = None;
        self.next_upload = 0;
        self.feed = None;
        self.subscribing = None;
        self.state = DocumentConnectionState::Disconnected;
    }
    /// The adapter owns the clock and invokes this for a declared RPC deadline.
    /// Retire the request, send cancellation and preserve an uncertain mutation
    /// until a new snapshot resolves its original operation key.
    pub fn request_expired(&mut self, connection: DocumentConnectionId, id: u64) {
        if !self.attached || connection.0 != self.generation {
            return;
        }
        let Some(pending) = self.pending.remove(&id) else {
            return;
        };
        self.cancellations.push(id);
        if matches!(pending, Pending::Unsubscribe) {
            return;
        }
        self.remote_error(
            pending,
            RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "request deadline expired".into(),
            },
        );
        self.issue = Some(DocumentConnectionIssue::DeadlineExpired);
    }
    /// Explicit retry after a recoverable condition changes. Structural edits
    /// retain their keys; no resource commands are queued or replayed here.
    pub fn resynchronize(&mut self) -> Result<(), DocumentConnectionIssue> {
        self.try_resume = false;
        if !self.attached {
            return Err(DocumentConnectionIssue::NotReady);
        }
        self.retire();
        self.abandon_fetch();
        self.abandon_upload();
        self.feed = None;
        self.subscribing = None;
        self.state = DocumentConnectionState::Synchronizing;
        Ok(())
    }

    /// Bounded effects: one subscription or one poll plus one mutation, with
    /// cancellation/close effects for retired work. Extracted mutations are
    /// uncertain until an acknowledgement, event or fresh snapshot proves them.
    pub fn take_requests(&mut self) -> Result<Vec<DocumentOutbound>, DocumentConnectionIssue> {
        if !self.attached {
            return Ok(vec![]);
        }
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if !self
            .pending
            .values()
            .any(|pending| matches!(pending, Pending::Unsubscribe))
            && let Some(id) = self.closing.take()
        {
            messages.push(self.request::<rpc::Unsubscribe>(
                DocumentSubscriptionRequest { subscription: id },
                Pending::Unsubscribe,
            )?);
        }
        if let Some(handle) = self.releasing.front().cloned() {
            if !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Release))
            {
                messages.push(self.request::<rpc::ReleaseBulk>(handle, Pending::Release)?);
            }
            return Ok(messages
                .into_iter()
                .map(|message| DocumentOutbound {
                    connection: DocumentConnectionId(self.generation),
                    message,
                })
                .collect());
        }
        if self.state == DocumentConnectionState::Live
            && let Some(upload) = &self.upload
        {
            let preparing = matches!(upload.phase, UploadPhase::Preparing);
            let applying = matches!(upload.phase, UploadPhase::Applying);
            if preparing
                && !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::PrepareUpload(_)))
            {
                let request = upload.request.clone();
                messages.push(self.request::<rpc::PrepareUpload>(
                    request.clone(),
                    Pending::PrepareUpload(request.upload),
                )?);
            } else if applying
                && !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::Apply { .. }))
            {
                let handle = upload.handle.clone().expect("prepared upload");
                let key = upload.key.clone();
                messages.push(self.request::<rpc::ApplyUpload>(
                    handle,
                    Pending::Apply {
                        key,
                        uploaded: true,
                    },
                )?);
            }
        }

        if self.fetching.is_some() {
            return Ok(messages
                .into_iter()
                .map(|message| DocumentOutbound {
                    connection: DocumentConnectionId(self.generation),
                    message,
                })
                .collect());
        }
        match self.state {
            DocumentConnectionState::Synchronizing if self.fetching.is_none() => {
                if !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::Subscribe(_) | Pending::Resume(_)))
                {
                    let subscription = if let Some(id) = self.subscribing {
                        id
                    } else {
                        self.next_subscription = self
                            .next_subscription
                            .checked_add(1)
                            .ok_or_else(|| self.block(DocumentConnectionIssue::IdExhausted))?;
                        self.subscribing = Some(self.next_subscription);
                        self.next_subscription
                    };
                    if self.try_resume {
                        let cached = self
                            .projection
                            .as_ref()
                            .expect("cached resume projection")
                            .confirmed();
                        let request = DocumentResumeRequest {
                            subscription,
                            epoch: cached.epoch.clone(),
                            after: cached.sequence,
                        };
                        messages.push(
                            self.request::<rpc::Resume>(request, Pending::Resume(subscription))?,
                        );
                    } else {
                        messages.push(self.request::<rpc::Subscribe>(
                            DocumentSubscriptionRequest { subscription },
                            Pending::Subscribe(subscription),
                        )?);
                    }
                }
            }
            DocumentConnectionState::Live => {
                if let Some(feed) = &self.feed
                    && !self
                        .pending
                        .values()
                        .any(|pending| matches!(pending, Pending::Poll { .. }))
                {
                    let (subscription, after) = (feed.id, feed.cursor);
                    messages.push(self.request::<rpc::Poll>(
                        DocumentPollRequest {
                            subscription,
                            after,
                        },
                        Pending::Poll {
                            subscription,
                            after,
                        },
                    )?);
                }
                if self.upload.is_none()
                    && !self
                        .pending
                        .values()
                        .any(|pending| matches!(pending, Pending::Apply { .. }))
                {
                    match self
                        .projection
                        .as_mut()
                        .expect("live projection")
                        .next_request()
                    {
                        Ok(Some(mutation)) => {
                            let key = mutation.key.clone();
                            let probe = rpc::Apply::request(u64::MAX, &mutation).map_err(|_| {
                                self.block(DocumentConnectionIssue::RequestTooLarge)
                            })?;
                            let inline = serde_json::to_vec(&probe)
                                .map_err(|_| self.block(DocumentConnectionIssue::RequestTooLarge))?
                                .len()
                                <= cate_protocol::MAX_CONTROL_BYTES;
                            drop(probe);
                            if inline {
                                messages.push(self.request::<rpc::Apply>(
                                    mutation,
                                    Pending::Apply {
                                        key,
                                        uploaded: false,
                                    },
                                )?);
                            } else {
                                let bytes = serde_json::to_vec(&mutation).map_err(|_| {
                                    self.block(DocumentConnectionIssue::RequestTooLarge)
                                })?;
                                if bytes.len() as u64 > rpc::MAX_DOCUMENT_UPLOAD_BYTES {
                                    return Err(
                                        self.block(DocumentConnectionIssue::RequestTooLarge)
                                    );
                                }
                                self.next_upload =
                                    self.next_upload.checked_add(1).ok_or_else(|| {
                                        self.block(DocumentConnectionIssue::IdExhausted)
                                    })?;
                                let request = DocumentUploadRequest {
                                    upload: self.next_upload,
                                    length: bytes.len() as u64,
                                    sha256: Sha256::digest(&bytes).into(),
                                };
                                self.upload = Some(Upload {
                                    request: request.clone(),
                                    key,
                                    bytes: bytes.into(),
                                    handle: None,
                                    phase: UploadPhase::Preparing,
                                });
                                messages.push(self.request::<rpc::PrepareUpload>(
                                    request.clone(),
                                    Pending::PrepareUpload(request.upload),
                                )?);
                            }
                        }
                        Ok(None) => {}
                        Err(ProjectionError::ResyncRequired) => {
                            self.resynchronize()?;
                        }
                        Err(error) => {
                            self.issue = Some(DocumentConnectionIssue::Projection(error));
                        }
                    }
                }
            }
            _ => {}
        }
        let connection = DocumentConnectionId(self.generation);
        Ok(messages
            .into_iter()
            .map(|message| DocumentOutbound {
                connection,
                message,
            })
            .collect())
    }

    pub fn receive(
        &mut self,
        connection: DocumentConnectionId,
        message: Message,
    ) -> Result<(), DocumentConnectionIssue> {
        if !self.attached || connection.0 != self.generation {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        };
        let Some(pending) = self.pending.remove(&id) else {
            // Retired/cancelled/completed IDs need no unbounded tombstone set.
            return if id != 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(self.block(DocumentConnectionIssue::MalformedReply))
            };
        };
        let value = match reply {
            Reply::Ok(value) => value,
            Reply::Error(error) => {
                self.remote_error(pending, error);
                return Ok(());
            }
        };
        match pending {
            Pending::Subscribe(subscription) => {
                let result = self.decode::<rpc::Subscribe>(value)?;
                match result {
                    DocumentRpcResult::Value(subscribed) => {
                        self.install(subscription, subscribed)?;
                    }
                    DocumentRpcResult::Bulk(handle) => {
                        if handle.descriptor.id == 0
                            || handle.descriptor.length > rpc::MAX_DOCUMENT_BULK_BYTES
                        {
                            return Err(self.block(DocumentConnectionIssue::MalformedReply));
                        }
                        self.fetching = Some((
                            DocumentBulkFetch {
                                connection,
                                subscription,
                                kind: DocumentBulkKind::Snapshot,
                                handle,
                            },
                            false,
                        ));
                    }
                    DocumentRpcResult::Rejected(error) => {
                        self.block(DocumentConnectionIssue::Domain(error));
                    }
                }
            }
            Pending::Resume(subscription) => {
                let result = self.decode::<rpc::Resume>(value)?;
                match result {
                    DocumentRpcResult::Value(resumed) => {
                        self.install_resume(subscription, resumed)?
                    }
                    DocumentRpcResult::Bulk(handle) => {
                        if handle.descriptor.id == 0
                            || handle.descriptor.length > rpc::MAX_DOCUMENT_BULK_BYTES
                        {
                            return Err(self.block(DocumentConnectionIssue::MalformedReply));
                        }
                        self.fetching = Some((
                            DocumentBulkFetch {
                                connection,
                                subscription,
                                kind: DocumentBulkKind::Resume,
                                handle,
                            },
                            false,
                        ));
                    }
                    DocumentRpcResult::Rejected(error) => {
                        self.block(DocumentConnectionIssue::Domain(error));
                    }
                }
            }
            Pending::Poll {
                subscription,
                after,
            } => {
                let reply = self.decode::<rpc::Poll>(value)?;
                self.poll_reply(subscription, after, reply)?;
            }
            Pending::PrepareUpload(id) => {
                let result = self.decode::<rpc::PrepareUpload>(value)?;
                let DocumentRpcResult::Value(handle) = result else {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                };
                let Some(upload) = &mut self.upload else {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                };
                if upload.request.upload != id
                    || handle.descriptor.id == 0
                    || handle.descriptor.length != upload.request.length
                    || handle.descriptor.sha256 != upload.request.sha256
                {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                }
                upload.handle = Some(handle);
                upload.phase = UploadPhase::Transferring(false);
            }
            Pending::Apply { key, uploaded } => {
                let result = if uploaded {
                    self.decode::<rpc::ApplyUpload>(value)?
                } else {
                    self.decode::<rpc::Apply>(value)?
                };
                if matches!(result, DocumentRpcResult::Bulk(_)) {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                }
                self.abandon_upload();
                let stop = match &result {
                    DocumentRpcResult::Rejected(
                        error @ (DocumentCommandError::LimitExceeded
                        | DocumentCommandError::PersistenceBlocked
                        | DocumentCommandError::PersistenceFailure
                        | DocumentCommandError::Stopped),
                    ) => Some(error.clone()),
                    _ => None,
                };
                let projection = self.projection.as_mut().expect("mutation projection");
                let result = match result {
                    DocumentRpcResult::Bulk(_) => {
                        unreachable!("bulk mutation reply rejected above")
                    }
                    DocumentRpcResult::Value(ack) => projection.acknowledge(&key, ack),
                    DocumentRpcResult::Rejected(error) => {
                        self.issue = Some(DocumentConnectionIssue::Domain(error.clone()));
                        projection.reject(&key, error)
                    }
                };
                if let Err(error) = result {
                    self.issue = Some(DocumentConnectionIssue::Projection(error));
                    self.resynchronize()?;
                } else if let Some(error) = stop {
                    self.block(DocumentConnectionIssue::Domain(error));
                } else if self
                    .projection
                    .as_ref()
                    .expect("mutation projection")
                    .needs_snapshot()
                {
                    self.resynchronize()?;
                }
            }
            Pending::Release => {
                let _ = self.decode::<rpc::ReleaseBulk>(value)?;
                self.releasing.pop_front();
            }
            Pending::Unsubscribe => {
                let _ = self.decode::<rpc::Unsubscribe>(value)?;
            }
        }
        Ok(())
    }

    fn poll_reply(
        &mut self,
        subscription: u64,
        after: u64,
        reply: DocumentPollReply,
    ) -> Result<(), DocumentConnectionIssue> {
        let expected = match reply.item {
            DocumentFeedItem::Idle => Some(after),
            _ => after.checked_add(1),
        };
        if reply.subscription != subscription
            || expected != Some(reply.cursor)
            || !self
                .feed
                .as_ref()
                .is_some_and(|feed| feed.id == subscription && feed.cursor == after)
        {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        }
        match reply.item {
            DocumentFeedItem::Bulk(handle) => {
                if handle.descriptor.id == 0
                    || handle.descriptor.length > rpc::MAX_DOCUMENT_BULK_BYTES
                {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                }
                self.fetching = Some((
                    DocumentBulkFetch {
                        connection: DocumentConnectionId(self.generation),
                        subscription,
                        kind: DocumentBulkKind::Poll {
                            after,
                            cursor: reply.cursor,
                        },
                        handle,
                    },
                    false,
                ));
            }
            DocumentFeedItem::Event(event) => {
                if let Err(error) = self
                    .projection
                    .as_mut()
                    .expect("live projection")
                    .apply_event(event)
                {
                    self.issue = Some(DocumentConnectionIssue::Projection(error));
                    self.resynchronize()?;
                } else {
                    self.feed.as_mut().expect("active feed").cursor = reply.cursor;
                }
            }
            DocumentFeedItem::Idle => {}
            DocumentFeedItem::ResyncRequired(reason) => {
                if reason == DocumentFeedFailure::TooLarge {
                    self.block(DocumentConnectionIssue::Feed(reason));
                } else {
                    self.issue = Some(DocumentConnectionIssue::Feed(reason));
                    self.resynchronize()?;
                }
            }
        }
        Ok(())
    }

    /// Native adapters use this to dispose an abandoned transfer promptly.
    pub fn is_bulk_fetch_current(&self, fetch: &DocumentBulkFetch) -> bool {
        self.fetching
            .as_ref()
            .is_some_and(|(current, _)| current == fetch)
    }

    pub fn take_bulk_fetch(&mut self) -> Option<DocumentBulkFetch> {
        let (fetch, emitted) = self.fetching.as_mut()?;
        if *emitted {
            return None;
        }
        *emitted = true;
        Some(fetch.clone())
    }
    /// No state becomes live until length, digest, JSON and projection validate.
    /// Obsolete callbacks from replaced transports or fetches are harmless.
    pub fn complete_bulk_fetch(
        &mut self,
        fetch: &DocumentBulkFetch,
        bytes: &[u8],
    ) -> Result<(), DocumentConnectionIssue> {
        if !self
            .fetching
            .as_ref()
            .is_some_and(|(current, _)| current == fetch)
        {
            return Ok(());
        }
        if bytes.len() as u64 != fetch.handle.descriptor.length
            || Sha256::digest(bytes).as_slice() != fetch.handle.descriptor.sha256
        {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        }
        match fetch.kind {
            DocumentBulkKind::Snapshot => {
                let subscribed = cate_protocol::decode_json(bytes)
                    .map_err(|_| self.block(DocumentConnectionIssue::MalformedReply))?;
                self.install(fetch.subscription, subscribed)?;
            }
            DocumentBulkKind::Resume => {
                let resumed = cate_protocol::decode_json(bytes)
                    .map_err(|_| self.block(DocumentConnectionIssue::MalformedReply))?;
                self.install_resume(fetch.subscription, resumed)?;
            }
            DocumentBulkKind::Poll { after, cursor } => {
                let reply: DocumentPollReply = cate_protocol::decode_json(bytes)
                    .map_err(|_| self.block(DocumentConnectionIssue::MalformedReply))?;
                if reply.cursor != cursor || !matches!(reply.item, DocumentFeedItem::Event(_)) {
                    return Err(self.block(DocumentConnectionIssue::MalformedReply));
                }
                self.poll_reply(fetch.subscription, after, reply)?;
            }
        }
        self.fetching = None;
        self.queue_release(fetch.handle.clone());
        Ok(())
    }
    pub fn bulk_fetch_failed(&mut self, fetch: &DocumentBulkFetch) {
        if self
            .fetching
            .as_ref()
            .is_some_and(|(current, _)| current == fetch)
        {
            let _ = self.resynchronize();
        }
    }
    pub fn is_bulk_upload_current(&self, effect: &DocumentBulkUpload) -> bool {
        self.attached
            && self.state == DocumentConnectionState::Live
            && effect.connection.0 == self.generation
            && self.upload.as_ref().is_some_and(|upload| {
                upload.request.upload == effect.upload
                    && upload.handle.as_ref() == Some(&effect.handle)
                    && matches!(upload.phase, UploadPhase::Transferring(_))
            })
    }
    pub fn take_bulk_upload(&mut self) -> Option<DocumentBulkUpload> {
        if !self.attached || self.state != DocumentConnectionState::Live {
            return None;
        }
        let upload = self.upload.as_mut()?;
        let UploadPhase::Transferring(emitted) = &mut upload.phase else {
            return None;
        };
        if *emitted {
            return None;
        }
        *emitted = true;
        Some(DocumentBulkUpload {
            connection: DocumentConnectionId(self.generation),
            upload: upload.request.upload,
            handle: upload.handle.clone().expect("prepared upload"),
            bytes: upload.bytes.clone(),
        })
    }
    pub fn complete_bulk_upload(
        &mut self,
        effect: &DocumentBulkUpload,
    ) -> Result<(), DocumentConnectionIssue> {
        if !self.is_bulk_upload_current(effect) {
            return Ok(());
        }
        if effect.bytes.len() as u64 != effect.handle.descriptor.length
            || Sha256::digest(&effect.bytes).as_slice() != effect.handle.descriptor.sha256
        {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        }
        self.upload.as_mut().expect("current upload").phase = UploadPhase::Applying;
        Ok(())
    }
    pub fn bulk_upload_failed(&mut self, effect: &DocumentBulkUpload) {
        if self.is_bulk_upload_current(effect) {
            let _ = self.resynchronize();
        }
    }
    fn abandon_upload(&mut self) {
        if let Some(upload) = self.upload.take()
            && let Some(handle) = upload.handle
        {
            self.queue_release(handle);
        }
    }
    fn queue_release(&mut self, handle: BulkHandle) {
        if self.releasing.contains(&handle) {
            return;
        }
        if self.releasing.len() == 2 {
            self.retire();
            self.state = DocumentConnectionState::Blocked;
            self.issue = Some(DocumentConnectionIssue::MalformedReply);
            return;
        }
        self.releasing.push_back(handle);
    }
    fn abandon_fetch(&mut self) {
        if let Some((fetch, _)) = self.fetching.take() {
            self.closing = Some(fetch.subscription);
            self.queue_release(fetch.handle);
        }
    }
    fn install_resume(
        &mut self,
        subscription: u64,
        resumed: DocumentResumed,
    ) -> Result<(), DocumentConnectionIssue> {
        if resumed.subscription != subscription {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        }
        match resumed.state {
            DocumentResumeState::Snapshot(snapshot) => self.install(
                subscription,
                DocumentSubscribed {
                    subscription,
                    snapshot,
                },
            ),
            DocumentResumeState::Changes(changes) => {
                let result = self
                    .projection
                    .as_mut()
                    .expect("resume projection")
                    .install_changes(changes);
                if let Err(error) = result {
                    self.closing = Some(subscription);
                    return Err(self.block(DocumentConnectionIssue::Projection(error)));
                }
                self.finish_sync(subscription);
                Ok(())
            }
        }
    }
    fn install(
        &mut self,
        subscription: u64,
        subscribed: DocumentSubscribed,
    ) -> Result<(), DocumentConnectionIssue> {
        if subscribed.subscription != subscription {
            return Err(self.block(DocumentConnectionIssue::MalformedReply));
        }
        let installed = if let Some(projection) = &mut self.projection {
            projection.install_snapshot(subscribed.snapshot)
        } else {
            DocumentProjection::new(self.client.clone(), subscribed.snapshot).map(
                |mut projection| {
                    if let Some(saved) = self.arranging.take() {
                        projection.arrange_windows(saved);
                    }
                    self.projection = Some(projection);
                },
            )
        };
        if let Err(error) = installed {
            self.closing = Some(subscription);
            return Err(self.block(DocumentConnectionIssue::Projection(error)));
        }
        self.finish_sync(subscription);
        Ok(())
    }
    fn finish_sync(&mut self, subscription: u64) {
        if matches!(
            self.issue,
            Some(DocumentConnectionIssue::Projection(
                ProjectionError::DurableHistoryMissing { .. }
            ))
        ) {
            self.issue = None;
        }
        self.subscribing = None;
        self.feed = Some(Feed {
            id: subscription,
            cursor: 0,
        });
        self.state = DocumentConnectionState::Live;
    }

    fn request<M: RpcMethod>(
        &mut self,
        params: M::Params,
        pending: Pending,
    ) -> Result<Message, DocumentConnectionIssue> {
        let id = self
            .next_rpc
            .checked_add(1)
            .ok_or_else(|| self.block(DocumentConnectionIssue::IdExhausted))?;
        let message = M::request(id, &params)
            .map_err(|_| self.block(DocumentConnectionIssue::RequestTooLarge))?;
        if serde_json::to_vec(&message)
            .map_err(|_| self.block(DocumentConnectionIssue::RequestTooLarge))?
            .len()
            > cate_protocol::MAX_CONTROL_BYTES
        {
            return Err(self.block(DocumentConnectionIssue::RequestTooLarge));
        }
        self.next_rpc = id;
        self.pending.insert(id, pending);
        Ok(message)
    }
    fn decode<M: RpcMethod>(
        &mut self,
        value: serde_json::Value,
    ) -> Result<M::Output, DocumentConnectionIssue> {
        M::decode_output(value).map_err(|_| self.block(DocumentConnectionIssue::MalformedReply))
    }
    fn retire(&mut self) {
        self.pending.retain(|id, pending| {
            // A failed replacement may leave the previous subscription
            // installed. Its exact cleanup is independent of synchronization.
            if matches!(pending, Pending::Unsubscribe) {
                return true;
            }
            self.cancellations.push(*id);
            false
        });
    }
    fn block(&mut self, issue: DocumentConnectionIssue) -> DocumentConnectionIssue {
        self.retire();
        self.abandon_fetch();
        self.abandon_upload();
        self.closing = self.feed.take().map(|feed| feed.id).or(self.closing);
        self.subscribing = None;
        self.state = DocumentConnectionState::Blocked;
        self.issue = Some(issue.clone());
        issue
    }
    fn remote_error(&mut self, pending: Pending, error: RpcError) {
        if matches!(pending, Pending::Unsubscribe) {
            return;
        }
        let retry = matches!(
            error.code,
            RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
        );
        if matches!(pending, Pending::Release) {
            if !retry {
                self.releasing.pop_front();
                self.block(DocumentConnectionIssue::Remote(error));
            }
            return;
        }
        if retry && matches!(pending, Pending::PrepareUpload(_)) {
            self.issue = Some(DocumentConnectionIssue::Remote(error));
            return;
        }
        let upload_recover = (matches!(pending, Pending::PrepareUpload(_))
            || (self.upload.is_some() && matches!(pending, Pending::Apply { .. })))
            && matches!(error.code, RpcErrorCode::Gone | RpcErrorCode::Conflict);
        let recover = upload_recover
            || matches!(
                pending,
                Pending::Poll { .. } | Pending::Subscribe(_) | Pending::Resume(_)
            ) && matches!(error.code, RpcErrorCode::Gone | RpcErrorCode::Conflict);
        self.issue = Some(DocumentConnectionIssue::Remote(error.clone()));
        if retry
            && matches!(
                pending,
                Pending::Subscribe(_) | Pending::Resume(_) | Pending::Poll { .. }
            )
        {
            return;
        }
        if recover || (retry && matches!(pending, Pending::Apply { .. })) {
            let _ = self.resynchronize();
        } else {
            self.block(DocumentConnectionIssue::Remote(error));
        }
    }
}
