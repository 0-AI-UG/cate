use cate_protocol::{
    BulkHandle, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    terminal_rpc::{self as rpc, TerminalSelection, TerminalTextRequest, TerminalTextTarget},
    terminal_screen::Cursor,
};
use sha2::{Digest, Sha256};
use std::{error::Error, fmt, time::Duration};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalTextRetry {
    pub connection: TerminalTextAttachment,
    pub delay: Duration,
    token: u64,
}
struct Retry {
    effect: TerminalTextRetry,
    taken: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalTextAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalTextReadId(u64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalTextIssue {
    NotConnected,
    Busy,
    InvalidRequest,
    IdExhausted,
    MalformedReply,
    CorruptContent,
    DeadlineExceeded,
    Remote(RpcError),
}
impl fmt::Display for TerminalTextIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for TerminalTextIssue {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalTextFailure {
    Remote(RpcError),
    Evicted,
    Download,
    Cancelled,
    Disconnected,
    Deadline,
}
/// Verified UTF-8 from an immutable revision-bound capture, never an OS clipboard.
/// Contents deliberately have no Debug implementation.
pub struct TerminalTextBytes {
    pub text: String,
    pub sha256: [u8; 32],
}
pub struct TerminalTextResult {
    pub attachment: TerminalTextAttachment,
    pub read: TerminalTextReadId,
    pub target: TerminalTextTarget,
    pub result: Result<TerminalTextBytes, TerminalTextFailure>,
}
pub struct TerminalTextOutbound {
    pub connection: TerminalTextAttachment,
    pub message: Message,
}
#[derive(Clone, PartialEq, Eq)]
pub struct TerminalTextBulkFetch {
    pub connection: TerminalTextAttachment,
    pub read: TerminalTextReadId,
    pub handle: BulkHandle,
}
struct Read {
    request: TerminalTextRequest,
    attempts: u8,
    discard: bool,
    fetch: Option<(TerminalTextBulkFetch, bool)>,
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
/// Pure connection-scoped copy ownership. Time and transfer I/O
/// belong to adapters. Reads are never journaled or replayed after reconnect.
#[derive(Default)]
pub struct TerminalTextConnection {
    generation: u64,
    attachment: Option<TerminalTextAttachment>,
    next_read: u64,
    next_rpc: u64,
    next_retry: u64,
    retry: Option<Retry>,
    active: Option<Read>,
    cleanup: Option<Cleanup>,
    pending: Option<(u64, Pending)>,
    cancellations: Vec<u64>,
    result: Option<TerminalTextResult>,
}
impl TerminalTextConnection {
    pub fn attachment(&self) -> Option<TerminalTextAttachment> {
        self.attachment
    }
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }
    pub fn take_result(&mut self) -> Option<TerminalTextResult> {
        self.result.take()
    }
    pub fn attach(&mut self) -> Result<TerminalTextAttachment, TerminalTextIssue> {
        if let Some(previous) = self.attachment {
            self.connection_lost(previous);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(TerminalTextIssue::IdExhausted)?;
        let attachment = TerminalTextAttachment(self.generation);
        self.attachment = Some(attachment);
        self.next_rpc = 0;
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: TerminalTextAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        if self.active.is_some() {
            self.finish(Err(TerminalTextFailure::Disconnected));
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
        self.retry = None;
        self.cleanup = None;
        self.cancellations.clear();
    }
    pub fn read(
        &mut self,
        cursor: Cursor,
        selection: TerminalSelection,
    ) -> Result<TerminalTextReadId, TerminalTextIssue> {
        self.read_target(TerminalTextTarget::Observed { cursor, selection })
    }

    pub fn read_target(
        &mut self,
        target: TerminalTextTarget,
    ) -> Result<TerminalTextReadId, TerminalTextIssue> {
        if self.attachment.is_none() {
            return Err(TerminalTextIssue::NotConnected);
        }
        if self.active.is_some() {
            return Err(TerminalTextIssue::Busy);
        }
        let id = self
            .next_read
            .checked_add(1)
            .ok_or(TerminalTextIssue::IdExhausted)?;
        let request = TerminalTextRequest { read: id, target };
        if !request.valid() {
            return Err(TerminalTextIssue::InvalidRequest);
        }
        self.next_read = id;
        self.result = None;
        self.active = Some(Read {
            request,
            attempts: 0,
            discard: false,
            fetch: None,
        });
        Ok(TerminalTextReadId(id))
    }
    /// A pending read keeps resolving until its ticket can be released. Cancel
    /// does not abandon an unknown capture or publish its eventual content.
    pub fn cancel(&mut self) -> bool {
        let Some(read) = &mut self.active else {
            return false;
        };
        read.discard = true;
        if read.fetch.is_some() || read.attempts == 0 {
            self.finish(Err(TerminalTextFailure::Cancelled));
        }
        true
    }
    fn finish(&mut self, result: Result<TerminalTextBytes, TerminalTextFailure>) {
        let Some(read) = self.active.take() else {
            return;
        };
        if let Some((fetch, _)) = read.fetch {
            self.cleanup = Some(Cleanup {
                handle: fetch.handle,
                attempts: 0,
            });
        }
        self.retry = None;
        self.result = Some(TerminalTextResult {
            attachment: self.attachment.expect("active read attachment"),
            read: TerminalTextReadId(read.request.read),
            target: read.request.target,
            result,
        });
    }
    pub fn take_requests(&mut self) -> Result<Vec<TerminalTextOutbound>, TerminalTextIssue> {
        let Some(connection) = self.attachment else {
            return Ok(vec![]);
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.pending.is_none() && self.retry.is_none() {
            let id = self
                .next_rpc
                .checked_add(1)
                .ok_or(TerminalTextIssue::IdExhausted)?;
            let request = if let Some(cleanup) = &mut self.cleanup {
                if cleanup.attempts >= 3 {
                    return Err(TerminalTextIssue::DeadlineExceeded);
                }
                cleanup.attempts += 1;
                Some((
                    rpc::ReleaseText::request(id, &cleanup.handle),
                    Pending::Release,
                ))
            } else if let Some(read) = &mut self.active {
                if read.fetch.is_none() {
                    if read.attempts >= 3 {
                        return Err(TerminalTextIssue::DeadlineExceeded);
                    }
                    read.attempts += 1;
                    Some((rpc::CopyText::request(id, &read.request), Pending::Read))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((request, pending)) = request {
                messages.push(request.map_err(|_| TerminalTextIssue::MalformedReply)?);
                self.next_rpc = id;
                self.pending = Some((id, pending));
            }
        }
        Ok(messages
            .into_iter()
            .map(|message| TerminalTextOutbound {
                connection,
                message,
            })
            .collect())
    }
    fn retry(&mut self, pending: Pending) -> Result<(), TerminalTextIssue> {
        let attempts = match pending {
            Pending::Read => self.active.as_ref().expect("pending read").attempts,
            Pending::Release => self.cleanup.as_ref().expect("pending cleanup").attempts,
        };
        if attempts >= 3 {
            if matches!(pending, Pending::Read) {
                self.finish(Err(TerminalTextFailure::Deadline));
            }
            return Err(TerminalTextIssue::DeadlineExceeded);
        }
        self.next_retry = self
            .next_retry
            .checked_add(1)
            .ok_or(TerminalTextIssue::IdExhausted)?;
        self.retry = Some(Retry {
            effect: TerminalTextRetry {
                connection: self.attachment.expect("retry connection"),
                delay: Duration::from_millis(100u64 << (attempts - 1)),
                token: self.next_retry,
            },
            taken: false,
        });
        Ok(())
    }
    pub fn take_retry(&mut self) -> Option<TerminalTextRetry> {
        let retry = self.retry.as_mut()?;
        if retry.taken {
            return None;
        }
        retry.taken = true;
        Some(retry.effect)
    }
    pub fn is_retry_current(&self, retry: TerminalTextRetry) -> bool {
        self.attachment == Some(retry.connection)
            && self.retry.as_ref().is_some_and(|r| r.effect == retry)
    }
    pub fn retry_ready(&mut self, retry: TerminalTextRetry) {
        if self.is_retry_current(retry) {
            self.retry = None;
        }
    }
    pub fn request_expired(
        &mut self,
        connection: TerminalTextAttachment,
        id: u64,
    ) -> Result<(), TerminalTextIssue> {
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
        connection: TerminalTextAttachment,
        message: Message,
    ) -> Result<(), TerminalTextIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(TerminalTextIssue::MalformedReply);
        };
        if !self.pending.is_some_and(|(pending, _)| pending == id) {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(TerminalTextIssue::MalformedReply)
            };
        }
        let (_, pending) = self.pending.take().expect("matched response");
        let value = match reply {
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled
                        | RpcErrorCode::DeadlineExceeded
                        | RpcErrorCode::ResourceExhausted
                ) =>
            {
                return self.retry(pending);
            }
            Reply::Error(error) => {
                if matches!(pending, Pending::Read) {
                    let read = self.active.as_ref().expect("pending read");
                    self.finish(Err(if read.discard {
                        TerminalTextFailure::Cancelled
                    } else if error.code == RpcErrorCode::Gone
                        && matches!(read.request.target, TerminalTextTarget::Anchored { .. })
                    {
                        TerminalTextFailure::Evicted
                    } else {
                        TerminalTextFailure::Remote(error)
                    }));
                    return Ok(());
                }
                return Err(TerminalTextIssue::Remote(error));
            }
            Reply::Ok(value) => value,
        };
        match pending {
            Pending::Release => {
                rpc::ReleaseText::decode_output(value)
                    .map_err(|_| TerminalTextIssue::MalformedReply)?;
                self.cleanup = None;
            }
            Pending::Read => {
                let reply = rpc::CopyText::decode_output(value)
                    .map_err(|_| TerminalTextIssue::MalformedReply)?;
                let read = self.active.as_mut().expect("pending read");
                if !reply.matches(&read.request) {
                    return Err(TerminalTextIssue::MalformedReply);
                }
                let handle = reply.content;
                read.fetch = Some((
                    TerminalTextBulkFetch {
                        connection,
                        read: TerminalTextReadId(read.request.read),
                        handle,
                    },
                    false,
                ));
                if read.discard {
                    self.finish(Err(TerminalTextFailure::Cancelled));
                }
            }
        }
        Ok(())
    }
    pub fn take_bulk_fetch(&mut self) -> Option<TerminalTextBulkFetch> {
        let (fetch, taken) = self.active.as_mut()?.fetch.as_mut()?;
        if *taken {
            return None;
        }
        *taken = true;
        Some(fetch.clone())
    }
    pub fn is_bulk_fetch_current(&self, fetch: &TerminalTextBulkFetch) -> bool {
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
        fetch: &TerminalTextBulkFetch,
        bytes: Vec<u8>,
    ) -> Result<bool, TerminalTextIssue> {
        if !self.is_bulk_fetch_current(fetch) {
            return Ok(false);
        }
        if bytes.len() as u64 != fetch.handle.descriptor.length
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != fetch.handle.descriptor.sha256
        {
            return Err(TerminalTextIssue::CorruptContent);
        }
        let text = String::from_utf8(bytes).map_err(|_| TerminalTextIssue::CorruptContent)?;
        self.finish(Ok(TerminalTextBytes {
            text,
            sha256: fetch.handle.descriptor.sha256,
        }));
        Ok(true)
    }
    pub fn fail_bulk_fetch(&mut self, fetch: &TerminalTextBulkFetch) {
        if self.is_bulk_fetch_current(fetch) {
            self.finish(Err(TerminalTextFailure::Download));
        }
    }
}
