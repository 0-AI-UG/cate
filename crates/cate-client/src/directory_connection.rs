use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{self as rpc, FileListRequest, FileListingId, FilePath},
};
use std::{error::Error, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryListingId(u64);
/// Listing IDs of one workspace connection. Its Files views each own a
/// `DirectoryConnection` and draw their listing IDs from this one source.
#[derive(Debug, Default)]
pub struct DirectoryListingIds {
    last: u64,
}
impl DirectoryListingIds {
    fn next(&mut self) -> Result<DirectoryListingId, DirectoryConnectionIssue> {
        self.last = self
            .last
            .checked_add(1)
            .ok_or(DirectoryConnectionIssue::IdExhausted)?;
        Ok(DirectoryListingId(self.last))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryWatchRetry {
    connection: DirectoryAttachment,
    request: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryState {
    Disconnected,
    Idle,
    Loading,
    Closing,
    /// `complete` is false when the listing has another group of pages.
    Ready {
        complete: bool,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryConnectionIssue {
    NotConnected,
    InvalidPath,
    Busy,
    IdExhausted,
    MalformedReply,
    DeadlineExceeded,
    Remote(RpcError),
}
impl fmt::Display for DirectoryConnectionIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for DirectoryConnectionIssue {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryFailureReason {
    Remote(RpcError),
    Disconnected,
    Deadline,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryFailure {
    pub attachment: DirectoryAttachment,
    pub listing: DirectoryListingId,
    pub path: FilePath,
    pub reason: DirectoryFailureReason,
}
/// A folder's entries from the current group of pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedDirectory {
    pub listing: u64,
    /// The last page's number: observed entry actions cite it.
    pub page: u64,
    pub entries: Vec<rpc::FileEntry>,
    /// False when the listing has another group of pages.
    pub complete: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryPage {
    pub attachment: DirectoryAttachment,
    pub listing: DirectoryListingId,
    pub path: FilePath,
    pub page: ListedDirectory,
}
pub struct DirectoryOutbound {
    pub connection: DirectoryAttachment,
    pub message: Message,
}
struct Intent {
    id: DirectoryListingId,
    path: FilePath,
}
struct Cursor {
    intent: Intent,
    after: Option<u64>,
    /// Entries of the pages received so far.
    entries: Vec<rpc::FileEntry>,
    complete: bool,
    queued: bool,
    started: bool,
    attempts: u8,
}
struct Cleanup {
    id: DirectoryListingId,
    attempts: u8,
}
#[derive(Clone, Copy)]
enum Pending {
    List,
    Close,
}
/// Pure directory ownership for one Files view. A listing asks page after
/// page and hands the caller groups of up to `MAX_DIRECTORY_PAGES` pages.
/// One latest navigation intent is retained and nothing is replayed after
/// a reconnect. Fatal errors require detach.
#[derive(Default)]
pub struct DirectoryConnection {
    generation: u64,
    attachment: Option<DirectoryAttachment>,
    next_rpc: u64,
    desired: Option<Intent>,
    cursor: Option<Cursor>,
    cleanup: Option<Cleanup>,
    pending: Option<(u64, Pending)>,
    watch_enabled: bool,
    watch_request: Option<u64>,
    watch_retry: Option<DirectoryWatchRetry>,
    invalidated: bool,
    cancellations: Vec<u64>,
    page: Option<DirectoryPage>,
    failure: Option<DirectoryFailure>,
}
impl DirectoryConnection {
    pub fn attachment(&self) -> Option<DirectoryAttachment> {
        self.attachment
    }
    pub fn state(&self) -> DirectoryState {
        if self.attachment.is_none() {
            return DirectoryState::Disconnected;
        }
        if self.desired.is_some() || self.invalidated {
            return DirectoryState::Loading;
        }
        if self.cleanup.is_some() {
            return DirectoryState::Closing;
        }
        match &self.cursor {
            Some(cursor) if cursor.queued || self.pending.is_some() => DirectoryState::Loading,
            Some(cursor) => DirectoryState::Ready {
                complete: cursor.complete,
            },
            None => DirectoryState::Idle,
        }
    }
    pub fn take_page(&mut self) -> Option<DirectoryPage> {
        self.page.take()
    }

    /// Requests the next group only from the most recent consumed receipt.
    pub fn continue_after(&mut self, listing: DirectoryListingId, page: u64) -> bool {
        if self.state() != (DirectoryState::Ready { complete: false }) || self.page.is_some() {
            return false;
        }
        let Some(cursor) = self
            .cursor
            .as_mut()
            .filter(|cursor| cursor.intent.id == listing && cursor.after == Some(page))
        else {
            return false;
        };
        cursor.queued = true;
        true
    }

    pub fn take_failure(&mut self) -> Option<DirectoryFailure> {
        self.failure.take()
    }
    /// Watch the cursor after the caller consumes its first page.
    pub fn set_watch_enabled(&mut self, enabled: bool) {
        self.watch_enabled = enabled;
        if !enabled {
            self.cancel_watch();
        }
    }
    pub fn watch_retry(&self) -> Option<DirectoryWatchRetry> {
        self.watch_retry
    }
    pub fn retry_watch(&mut self, retry: DirectoryWatchRetry) {
        if self.watch_retry == Some(retry) {
            self.watch_retry = None;
        }
    }
    pub fn invalidated_listing(&self) -> Option<DirectoryListingId> {
        self.cursor
            .as_ref()
            .filter(|_| self.invalidated)
            .map(|cursor| cursor.intent.id)
    }
    pub fn attach(&mut self) -> Result<DirectoryAttachment, DirectoryConnectionIssue> {
        if let Some(previous) = self.attachment {
            self.connection_lost(previous);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(DirectoryConnectionIssue::IdExhausted)?;
        let attachment = DirectoryAttachment(self.generation);
        self.attachment = Some(attachment);
        self.next_rpc = 0;
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: DirectoryAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        let intent = self
            .desired
            .take()
            .or_else(|| self.cursor.take().map(|cursor| cursor.intent));
        if let Some(intent) = intent {
            self.failure = Some(DirectoryFailure {
                attachment,
                listing: intent.id,
                path: intent.path,
                reason: DirectoryFailureReason::Disconnected,
            });
        }
        self.attachment = None;
        self.cursor = None;
        self.cleanup = None;
        self.pending = None;
        self.watch_request = None;
        self.watch_retry = None;
        self.invalidated = false;
        self.cancellations.clear();
        self.page = None;
    }
    pub fn open(
        &mut self,
        ids: &mut DirectoryListingIds,
        path: FilePath,
    ) -> Result<DirectoryListingId, DirectoryConnectionIssue> {
        if self.attachment.is_none() {
            return Err(DirectoryConnectionIssue::NotConnected);
        }
        if !path.within_limit() {
            return Err(DirectoryConnectionIssue::InvalidPath);
        }
        let id = ids.next()?;
        self.failure = None;
        self.retire();
        self.desired = Some(Intent { id, path });
        Ok(id)
    }
    fn retire(&mut self) {
        self.cancel_watch();
        self.discard_page();
        self.invalidated = false;
        if let Some(cursor) = self.cursor.take()
            && cursor.started
        {
            self.cleanup = Some(Cleanup {
                id: cursor.intent.id,
                attempts: 0,
            });
        }
    }
    fn discard_page(&mut self) {
        self.page = None;
        if self
            .pending
            .is_some_and(|(_, kind)| matches!(kind, Pending::List))
        {
            let (id, _) = self.pending.take().expect("pending listing");
            self.cancellations.push(id);
        }
    }
    fn cancel_watch(&mut self) {
        self.watch_retry = None;
        if let Some(id) = self.watch_request.take() {
            self.cancellations.push(id);
        }
    }
    pub fn close(&mut self) -> bool {
        let owned = self.desired.is_some() || self.cursor.is_some() || self.cleanup.is_some();
        self.desired = None;
        self.failure = None;
        self.retire();
        owned
    }
    pub fn take_requests(&mut self) -> Result<Vec<DirectoryOutbound>, DirectoryConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(vec![]);
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.pending.is_none() {
            if self.cleanup.is_none()
                && self.cursor.is_none()
                && let Some(intent) = self.desired.take()
            {
                self.cursor = Some(Cursor {
                    intent,
                    after: None,
                    entries: Vec::new(),
                    complete: false,
                    queued: true,
                    started: false,
                    attempts: 0,
                });
            }
            let request = if self.cleanup.is_some() && self.watch_retry.is_some() {
                None
            } else if let Some(cleanup) = &mut self.cleanup {
                if cleanup.attempts >= 3 {
                    return Err(DirectoryConnectionIssue::DeadlineExceeded);
                }
                cleanup.attempts += 1;
                Some((
                    Pending::Close,
                    rpc::CloseListing::request(
                        self.next_rpc
                            .checked_add(1)
                            .ok_or(DirectoryConnectionIssue::IdExhausted)?,
                        &FileListingId {
                            listing: cleanup.id.0,
                        },
                    ),
                ))
            } else if let Some(cursor) = &mut self.cursor
                && cursor.queued
            {
                if cursor.attempts >= 3 {
                    return Err(DirectoryConnectionIssue::DeadlineExceeded);
                }
                cursor.attempts += 1;
                cursor.queued = false;
                cursor.started = true;
                Some((
                    Pending::List,
                    rpc::List::request(
                        self.next_rpc
                            .checked_add(1)
                            .ok_or(DirectoryConnectionIssue::IdExhausted)?,
                        &FileListRequest {
                            listing: cursor.intent.id.0,
                            path: cursor.intent.path.clone(),
                            after: cursor.after,
                        },
                    ),
                ))
            } else {
                None
            };
            if let Some((pending, message)) = request {
                let message = message.map_err(|_| DirectoryConnectionIssue::MalformedReply)?;
                self.next_rpc += 1;
                self.pending = Some((self.next_rpc, pending));
                messages.push(message);
            }
        }
        if self.watch_enabled
            && self.watch_request.is_none()
            && self.watch_retry.is_none()
            && !self.invalidated
            && self.pending.is_none()
            && self.page.is_none()
            && let Some(cursor) = self.cursor.as_ref().filter(|cursor| cursor.after.is_some())
        {
            let id = self
                .next_rpc
                .checked_add(1)
                .ok_or(DirectoryConnectionIssue::IdExhausted)?;
            messages.push(
                rpc::WatchListing::request(
                    id,
                    &FileListingId {
                        listing: cursor.intent.id.0,
                    },
                )
                .map_err(|_| DirectoryConnectionIssue::MalformedReply)?,
            );
            self.next_rpc = id;
            self.watch_request = Some(id);
        }
        Ok(messages
            .into_iter()
            .map(|message| DirectoryOutbound {
                connection,
                message,
            })
            .collect())
    }
    fn retry(&mut self, kind: Pending) -> Result<(), DirectoryConnectionIssue> {
        let attempts = match kind {
            Pending::List => {
                let cursor = self.cursor.as_mut().expect("pending cursor");
                cursor.queued = true;
                cursor.attempts
            }
            Pending::Close => self.cleanup.as_ref().expect("pending cleanup").attempts,
        };
        if attempts >= 3 {
            if matches!(kind, Pending::List) {
                self.reject(DirectoryFailureReason::Deadline);
            }
            return Err(DirectoryConnectionIssue::DeadlineExceeded);
        }
        Ok(())
    }
    pub fn request_expired(
        &mut self,
        connection: DirectoryAttachment,
        id: u64,
    ) -> Result<(), DirectoryConnectionIssue> {
        if self.attachment == Some(connection) && self.watch_request == Some(id) {
            self.cancel_watch();
        }
        if self.attachment == Some(connection)
            && self.pending.is_some_and(|(pending, _)| pending == id)
        {
            let (_, kind) = self.pending.take().expect("matched request");
            self.cancellations.push(id);
            self.retry(kind)?;
        }
        Ok(())
    }
    fn reject(&mut self, reason: DirectoryFailureReason) {
        self.cancel_watch();
        self.discard_page();
        let cursor = self.cursor.take().expect("failed cursor");
        self.failure = Some(DirectoryFailure {
            attachment: self.attachment.expect("active attachment"),
            listing: cursor.intent.id,
            path: cursor.intent.path,
            reason,
        });
        self.cleanup = Some(Cleanup {
            id: cursor.intent.id,
            attempts: 0,
        });
    }
    fn invalidate(&mut self) {
        self.cancel_watch();
        self.discard_page();
        self.invalidated = true;
        self.cursor.as_mut().expect("watched cursor").queued = false;
    }
    pub fn receive(
        &mut self,
        connection: DirectoryAttachment,
        message: Message,
    ) -> Result<(), DirectoryConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(DirectoryConnectionIssue::MalformedReply);
        };
        if self.watch_request == Some(id) {
            self.watch_request = None;
            match reply {
                Reply::Ok(value) => {
                    if rpc::WatchListing::decode_output(value)
                        .map_err(|_| DirectoryConnectionIssue::MalformedReply)?
                        .changed
                    {
                        self.invalidate();
                    }
                }
                Reply::Error(error) => match error.code {
                    RpcErrorCode::Cancelled
                    | RpcErrorCode::DeadlineExceeded
                    | RpcErrorCode::Conflict => {}
                    RpcErrorCode::ResourceExhausted => {
                        self.watch_retry = Some(DirectoryWatchRetry {
                            connection,
                            request: id,
                        });
                    }
                    RpcErrorCode::Gone => self.invalidate(),
                    _ => self.reject(DirectoryFailureReason::Remote(error)),
                },
            }
            return Ok(());
        }
        if !self.pending.is_some_and(|(pending, _)| pending == id) {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(DirectoryConnectionIssue::MalformedReply)
            };
        }
        let (_, kind) = self.pending.take().expect("matched response");
        let value = match reply {
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
                ) =>
            {
                return self.retry(kind);
            }
            Reply::Error(error)
                if matches!(kind, Pending::Close) && error.code == RpcErrorCode::Conflict =>
            {
                return self.retry(kind);
            }
            // The runtime is busy, as when many listings close at once: the
            // same close is sent again later.
            Reply::Error(error)
                if matches!(kind, Pending::Close)
                    && error.code == RpcErrorCode::ResourceExhausted =>
            {
                self.cleanup.as_mut().expect("pending cleanup").attempts = 0;
                self.watch_retry = Some(DirectoryWatchRetry {
                    connection,
                    request: id,
                });
                return Ok(());
            }
            Reply::Error(error)
                if matches!(kind, Pending::List)
                    && self.watch_enabled
                    && self
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| cursor.after.is_some())
                    && matches!(error.code, RpcErrorCode::Conflict | RpcErrorCode::Gone) =>
            {
                // With a concurrent watch, Conflict can be transient native
                // ownership. A stale continuation returns Gone on retry.
                if error.code == RpcErrorCode::Conflict
                    && self
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| cursor.attempts < 3)
                {
                    return self.retry(kind);
                }
                self.invalidate();
                return Ok(());
            }
            Reply::Error(error) => {
                if matches!(kind, Pending::List) {
                    self.reject(DirectoryFailureReason::Remote(error));
                    return Ok(());
                }
                return Err(DirectoryConnectionIssue::Remote(error));
            }
            Reply::Ok(value) => value,
        };
        match kind {
            Pending::Close => {
                rpc::CloseListing::decode_output(value)
                    .map_err(|_| DirectoryConnectionIssue::MalformedReply)?;
                self.cleanup = None;
            }
            Pending::List => {
                let page = rpc::List::decode_output(value)
                    .map_err(|_| DirectoryConnectionIssue::MalformedReply)?;
                let cursor = self.cursor.as_mut().expect("pending cursor");
                if !page.valid()
                    || page.listing != cursor.intent.id.0
                    || cursor.after.unwrap_or(0).checked_add(1) != Some(page.page)
                {
                    return Err(DirectoryConnectionIssue::MalformedReply);
                }
                cursor.after = Some(page.page);
                cursor.attempts = 0;
                cursor.entries.extend(page.entries);
                if !page.complete && !page.page.is_multiple_of(rpc::MAX_DIRECTORY_PAGES) {
                    cursor.queued = true;
                    return Ok(());
                }
                cursor.complete = page.complete;
                self.page = Some(DirectoryPage {
                    attachment: connection,
                    listing: cursor.intent.id,
                    path: cursor.intent.path.clone(),
                    page: ListedDirectory {
                        listing: page.listing,
                        page: page.page,
                        entries: std::mem::take(&mut cursor.entries),
                        complete: page.complete,
                    },
                });
            }
        }
        Ok(())
    }
}
