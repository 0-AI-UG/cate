use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{
        self as rpc, FileEntryKind, FilePath,
        search::{
            Batch, Cancel, MAX_SEARCH_BATCH_MATCHES, MAX_SEARCH_SNIPPET_BYTES, Poll, Search,
            SearchMatch, SearchMode, Start,
        },
    },
};
use std::{error::Error, fmt};

const MAX_ATTEMPTS: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSearchAttachment(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSearchId(u64);

/// Search IDs of one workspace connection. Its Files views each own a
/// `WorkspaceSearchConnection` and draw their search IDs from this source.
#[derive(Debug, Default)]
pub struct WorkspaceSearchIds {
    last: u64,
}

impl WorkspaceSearchIds {
    fn next(&mut self) -> Result<WorkspaceSearchId, WorkspaceSearchIssue> {
        self.last = self
            .last
            .checked_add(1)
            .ok_or(WorkspaceSearchIssue::IdExhausted)?;
        Ok(WorkspaceSearchId(self.last))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceSearchIssue {
    NotConnected,
    InvalidRequest,
    IdExhausted,
    MalformedReply,
    DeadlineExceeded,
    Remote(RpcError),
}

impl fmt::Display for WorkspaceSearchIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl Error for WorkspaceSearchIssue {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceSearchFailure {
    Remote(RpcError),
    Cancelled,
    Disconnected,
    Deadline,
}

/// One batch for the identified search, or a failure that invalidates its rows.
/// The contents deliberately have no Debug implementation.
pub struct WorkspaceSearchUpdate {
    pub attachment: WorkspaceSearchAttachment,
    pub search: WorkspaceSearchId,
    pub result: Result<Batch, WorkspaceSearchFailure>,
}

pub struct WorkspaceSearchOutbound {
    pub connection: WorkspaceSearchAttachment,
    pub message: Message,
}

struct Active {
    id: WorkspaceSearchId,
    request: Search,
    offset: Option<u16>,
    attempts: u8,
}

struct Cleanup {
    search: WorkspaceSearchId,
    attempts: u8,
}

#[derive(Clone, Copy)]
enum Pending {
    Search,
    Cleanup,
}

/// One Files view's search stream with one unconsumed update. Consuming each
/// batch allows the next poll. Time, transport and result presentation belong
/// to the adapter. An attachment change clears the stream and its readable
/// contents.
#[derive(Default)]
pub struct WorkspaceSearchConnection {
    generation: u64,
    attachment: Option<WorkspaceSearchAttachment>,
    last_rpc: u64,
    active: Option<Active>,
    update: Option<WorkspaceSearchUpdate>,
    pending: Option<(u64, Pending)>,
    cancel_rpc: Option<u64>,
    cleanup: Option<Cleanup>,
}

impl WorkspaceSearchConnection {
    pub fn attachment(&self) -> Option<WorkspaceSearchAttachment> {
        self.attachment
    }

    pub fn attach(&mut self) -> Result<WorkspaceSearchAttachment, WorkspaceSearchIssue> {
        if let Some(previous) = self.attachment {
            self.connection_lost(previous);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(WorkspaceSearchIssue::IdExhausted)?;
        let attachment = WorkspaceSearchAttachment(self.generation);
        self.attachment = Some(attachment);
        self.last_rpc = 0;
        Ok(attachment)
    }

    pub fn connection_lost(&mut self, attachment: WorkspaceSearchAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        if self.active.is_some() {
            self.finish(Err(WorkspaceSearchFailure::Disconnected));
        } else if self
            .update
            .as_ref()
            .is_some_and(|update| update.result.is_ok())
        {
            self.update = None;
        }
        self.attachment = None;
        self.pending = None;
        self.cancel_rpc = None;
        self.cleanup = None;
    }

    pub fn search(
        &mut self,
        ids: &mut WorkspaceSearchIds,
        request: Search,
    ) -> Result<WorkspaceSearchId, WorkspaceSearchIssue> {
        if self.attachment.is_none() {
            return Err(WorkspaceSearchIssue::NotConnected);
        }
        if !request.valid() {
            return Err(WorkspaceSearchIssue::InvalidRequest);
        }
        let id = ids.next()?;
        self.retire_active();
        self.active = Some(Active {
            id,
            request,
            offset: None,
            attempts: 0,
        });
        Ok(id)
    }

    pub fn cancel(&mut self) -> bool {
        if self.active.is_none() {
            return false;
        }
        self.finish(Err(WorkspaceSearchFailure::Cancelled));
        true
    }

    pub fn take_update(&mut self) -> Option<WorkspaceSearchUpdate> {
        self.update.take()
    }

    /// No search runs and no cancellation is outstanding.
    pub fn idle(&self) -> bool {
        self.active.is_none() && self.pending.is_none() && self.cleanup.is_none()
    }

    fn retire_active(&mut self) -> Option<WorkspaceSearchId> {
        self.update = None;
        let active = self.active.take()?;
        if let Some((id, Pending::Search)) = self.pending {
            self.pending = None;
            self.cancel_rpc = Some(id);
        }
        if active.offset.is_some() || active.attempts != 0 {
            self.cleanup = Some(Cleanup {
                search: active.id,
                attempts: 0,
            });
        }
        Some(active.id)
    }

    fn finish(&mut self, result: Result<Batch, WorkspaceSearchFailure>) {
        if let Some(search) = self.retire_active() {
            self.publish(search, result);
        }
    }

    fn publish(
        &mut self,
        search: WorkspaceSearchId,
        result: Result<Batch, WorkspaceSearchFailure>,
    ) {
        self.update = Some(WorkspaceSearchUpdate {
            attachment: self.attachment.expect("active search attachment"),
            search,
            result,
        });
    }

    pub fn take_requests(&mut self) -> Result<Vec<WorkspaceSearchOutbound>, WorkspaceSearchIssue> {
        let Some(connection) = self.attachment else {
            return Ok(Vec::new());
        };
        let request = self.next_request()?;
        let messages = self
            .cancel_rpc
            .take()
            .map(|id| Message::Cancel { id })
            .into_iter()
            .chain(request);
        Ok(messages
            .map(|message| WorkspaceSearchOutbound {
                connection,
                message,
            })
            .collect())
    }

    fn next_request(&mut self) -> Result<Option<Message>, WorkspaceSearchIssue> {
        if self.pending.is_some() {
            return Ok(None);
        }
        let has_search = self.active.is_some() && self.update.is_none();
        if self.cleanup.is_none() && !has_search {
            return Ok(None);
        }
        let id = self
            .last_rpc
            .checked_add(1)
            .ok_or(WorkspaceSearchIssue::IdExhausted)?;
        let (request, kind, attempts) = if let Some(cleanup) = &mut self.cleanup {
            let request = rpc::SearchCancel::request(
                id,
                &Cancel {
                    search: cleanup.search.0,
                },
            );
            (request, Pending::Cleanup, &mut cleanup.attempts)
        } else {
            let active = self.active.as_mut().expect("queued search");
            let request = match active.offset {
                Some(after) => rpc::SearchPoll::request(
                    id,
                    &Poll {
                        search: active.id.0,
                        after,
                    },
                ),
                None => rpc::SearchStart::request(
                    id,
                    &Start {
                        search: active.id.0,
                        request: active.request.clone(),
                    },
                ),
            };
            (request, Pending::Search, &mut active.attempts)
        };
        if *attempts == MAX_ATTEMPTS {
            return Err(WorkspaceSearchIssue::DeadlineExceeded);
        }
        let message = request.map_err(|_| WorkspaceSearchIssue::MalformedReply)?;
        *attempts += 1;
        self.last_rpc = id;
        self.pending = Some((id, kind));
        Ok(Some(message))
    }

    pub fn request_expired(
        &mut self,
        attachment: WorkspaceSearchAttachment,
        id: u64,
    ) -> Result<(), WorkspaceSearchIssue> {
        if self.attachment == Some(attachment)
            && let Some((pending, kind)) = self.pending
            && pending == id
        {
            self.pending = None;
            self.cancel_rpc = Some(id);
            return self.retry(kind);
        }
        Ok(())
    }

    fn retry(&mut self, kind: Pending) -> Result<(), WorkspaceSearchIssue> {
        match kind {
            Pending::Search => {
                if self.active.as_ref().expect("pending search").attempts == MAX_ATTEMPTS {
                    self.finish(Err(WorkspaceSearchFailure::Deadline));
                }
            }
            Pending::Cleanup => {
                if self.cleanup.as_ref().expect("pending cleanup").attempts == MAX_ATTEMPTS {
                    return Err(WorkspaceSearchIssue::DeadlineExceeded);
                }
            }
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        attachment: WorkspaceSearchAttachment,
        message: Message,
    ) -> Result<(), WorkspaceSearchIssue> {
        if self.attachment != Some(attachment) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(WorkspaceSearchIssue::MalformedReply);
        };
        let Some((_, kind)) = self.pending.filter(|(pending, _)| *pending == id) else {
            return if id > 0 && id <= self.last_rpc {
                Ok(())
            } else {
                Err(WorkspaceSearchIssue::MalformedReply)
            };
        };
        self.pending = None;
        let value = match reply {
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
                ) =>
            {
                return self.retry(kind);
            }
            Reply::Error(error) => {
                return match kind {
                    Pending::Search => {
                        self.finish(Err(WorkspaceSearchFailure::Remote(error)));
                        Ok(())
                    }
                    Pending::Cleanup => Err(WorkspaceSearchIssue::Remote(error)),
                };
            }
            Reply::Ok(value) => value,
        };
        if let Pending::Cleanup = kind {
            rpc::SearchCancel::decode_output(value)
                .map_err(|_| WorkspaceSearchIssue::MalformedReply)?;
            self.cleanup = None;
            return Ok(());
        }
        let active = self.active.as_mut().expect("pending search");
        let Some(after) = active.offset else {
            if rpc::SearchStart::decode_output(value).ok() != Some(active.id.0) {
                return self.invalid_reply();
            }
            active.offset = Some(0);
            active.attempts = 0;
            return Ok(());
        };
        let Ok(batch) = rpc::SearchPoll::decode_output(value) else {
            return self.invalid_reply();
        };
        if !valid_batch(active, after, &batch) {
            return self.invalid_reply();
        }
        if batch.done {
            self.finish(Ok(batch));
        } else {
            let search = active.id;
            active.offset = Some(batch.next);
            active.attempts = 0;
            if !batch.matches.is_empty() {
                self.publish(search, Ok(batch));
            }
        }
        Ok(())
    }

    fn invalid_reply(&mut self) -> Result<(), WorkspaceSearchIssue> {
        self.retire_active();
        Err(WorkspaceSearchIssue::MalformedReply)
    }
}

fn valid_batch(active: &Active, after: u16, batch: &Batch) -> bool {
    batch.search == active.id.0
        && batch.matches.len() <= MAX_SEARCH_BATCH_MATCHES
        && usize::from(after) + batch.matches.len() == usize::from(batch.next)
        && batch.next <= active.request.max_matches
        && (!batch.truncated || batch.done)
        && batch
            .matches
            .iter()
            .all(|row| valid_match(&active.request, row))
}

fn valid_match(request: &Search, row: &SearchMatch) -> bool {
    if !row.path.within_limit() || !path_in_scope(&row.path, request.scope.as_ref()) {
        return false;
    }
    match (&request.mode, row.kind, &row.content) {
        (SearchMode::Path, FileEntryKind::File | FileEntryKind::Directory, None) => true,
        (SearchMode::Content, FileEntryKind::File, Some(content)) => {
            let snippet = &content.snippet;
            let start = usize::from(content.match_start);
            let end = usize::from(content.match_end);
            content.line > 0
                && snippet.len() <= MAX_SEARCH_SNIPPET_BYTES
                && content
                    .snippet_start
                    .checked_add(snippet.len() as u32)
                    .is_some()
                && start < end
                && snippet.is_char_boundary(start)
                && snippet.is_char_boundary(end)
        }
        _ => false,
    }
}

fn path_in_scope(path: &FilePath, scope: Option<&FilePath>) -> bool {
    match (path, scope) {
        (FilePath::Utf8(path), Some(FilePath::WindowsUtf16(scope))) => {
            windows_path(&path.encode_utf16().collect::<Vec<_>>(), Some(scope))
        }
        (FilePath::Utf8(path), Some(FilePath::UnixBytes(scope))) => {
            unix_path(path.as_bytes(), Some(scope))
        }
        (FilePath::WindowsUtf16(path), Some(FilePath::Utf8(scope))) => {
            windows_path(path, Some(&scope.encode_utf16().collect::<Vec<_>>()))
        }
        (FilePath::WindowsUtf16(path), Some(FilePath::WindowsUtf16(scope))) => {
            windows_path(path, Some(scope))
        }
        (FilePath::WindowsUtf16(path), None) => windows_path(path, None),
        (FilePath::Utf8(path), Some(FilePath::Utf8(scope))) => {
            !path.contains(['\\', ':']) && unix_path(path.as_bytes(), Some(scope.as_bytes()))
        }
        (FilePath::Utf8(path), None) => {
            !path.contains(['\\', ':']) && unix_path(path.as_bytes(), None)
        }
        (FilePath::UnixBytes(path), Some(FilePath::Utf8(scope))) => {
            unix_path(path, Some(scope.as_bytes()))
        }
        (FilePath::UnixBytes(path), Some(FilePath::UnixBytes(scope))) => {
            unix_path(path, Some(scope))
        }
        (FilePath::UnixBytes(path), None) => unix_path(path, None),
        _ => false,
    }
}

fn windows_path(path: &[u16], scope: Option<&[u16]>) -> bool {
    !path.contains(&u16::from(b':'))
        && relative_in_scope(path, scope, |unit| [47, 92].contains(unit), 0, 46)
}

fn unix_path(path: &[u8], scope: Option<&[u8]>) -> bool {
    relative_in_scope(path, scope, |unit| *unit == b'/', 0, b'.')
}

fn relative_in_scope<T: Copy + PartialEq>(
    path: &[T],
    scope: Option<&[T]>,
    separator: impl Fn(&T) -> bool,
    nul: T,
    dot: T,
) -> bool {
    !path.contains(&nul)
        && path
            .split(&separator)
            .all(|part| !part.is_empty() && part != [dot] && part != [dot, dot])
        && scope.filter(|scope| *scope != [dot]).is_none_or(|scope| {
            let mut parts = path.split(&separator);
            scope
                .split(&separator)
                .all(|part| parts.next() == Some(part))
                && parts.next().is_some()
        })
}
