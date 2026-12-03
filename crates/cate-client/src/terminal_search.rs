use cate_protocol::{
    Message, Reply, RpcError, RpcMethod, terminal_rpc as rpc,
    terminal_screen::{Cursor, Frame},
};
use std::{error::Error, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSearchAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSearchId(u64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSearchIssue {
    NotConnected,
    Busy,
    InvalidRequest,
    IdExhausted,
    MalformedReply,
}
impl fmt::Display for TerminalSearchIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for TerminalSearchIssue {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSearchFailure {
    Remote(RpcError),
    Cancelled,
    Disconnected,
    Deadline,
}
/// Search text has no Debug representation and is never a persistent intent.
pub struct TerminalSearchResult {
    pub attachment: TerminalSearchAttachment,
    pub search: TerminalSearchId,
    pub result: Result<rpc::TerminalSearchReply, TerminalSearchFailure>,
}
impl TerminalSearchResult {
    /// Coordinates are usable only at the same native revision, even if the
    /// current viewport differs. This also protects already-completed results.
    pub fn selection(&self, frame: &Frame) -> Option<rpc::TerminalSelection> {
        let reply = self.result.as_ref().ok()?;
        if !frame.valid()
            || !reply.matches(&reply.request)
            || frame.cursor.epoch != reply.request.cursor.epoch
            || frame.cursor.terminal != reply.request.cursor.terminal
            || frame.cursor.revision != reply.request.cursor.revision
        {
            return None;
        }
        let found = reply.found.as_ref()?;
        if [found.start, found.end].iter().any(|p| {
            i32::from(p.line) < -(i32::from(frame.metadata.history_lines))
                || i32::from(p.line) >= i32::from(frame.size.rows)
                || p.col >= frame.size.cols
        }) {
            return None;
        }
        Some(found.clone())
    }
    pub fn history_offset(&self, frame: &Frame) -> Option<u16> {
        let found = self.selection(frame)?;
        Some(found.start.line.saturating_neg().max(0) as u16)
    }
}
pub struct TerminalSearchOutbound {
    pub connection: TerminalSearchAttachment,
    pub message: Message,
}
struct Active {
    request: rpc::TerminalSearchRequest,
    pending: Option<u64>,
}
/// Pure, bounded explicit read ownership. Time and transport belong to adapters.
#[derive(Default)]
pub struct TerminalSearchConnection {
    generation: u64,
    attachment: Option<TerminalSearchAttachment>,
    next_search: u64,
    next_rpc: u64,
    active: Option<Active>,
    cancellation: Option<u64>,
    result: Option<TerminalSearchResult>,
}
impl TerminalSearchConnection {
    pub fn attach(&mut self) -> Result<TerminalSearchAttachment, TerminalSearchIssue> {
        if let Some(old) = self.attachment {
            self.connection_lost(old);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(TerminalSearchIssue::IdExhausted)?;
        let attachment = TerminalSearchAttachment(self.generation);
        self.attachment = Some(attachment);
        self.next_rpc = 0;
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: TerminalSearchAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        if self.active.is_some() {
            self.finish(Err(TerminalSearchFailure::Disconnected));
        }
        if self.result.as_ref().is_some_and(|r| r.result.is_ok()) {
            self.result = None;
        }
        self.attachment = None;
        self.cancellation = None;
    }
    pub fn find(
        &mut self,
        cursor: Cursor,
        query: String,
        case_sensitive: bool,
        direction: rpc::TerminalSearchDirection,
        origin: Option<rpc::TerminalTextPoint>,
    ) -> Result<TerminalSearchId, TerminalSearchIssue> {
        if self.attachment.is_none() {
            return Err(TerminalSearchIssue::NotConnected);
        }
        if self.active.is_some() {
            return Err(TerminalSearchIssue::Busy);
        }
        let search = self
            .next_search
            .checked_add(1)
            .ok_or(TerminalSearchIssue::IdExhausted)?;
        let request = rpc::TerminalSearchRequest {
            search,
            cursor,
            query,
            case_sensitive,
            direction,
            origin,
        };
        if !request.valid() {
            return Err(TerminalSearchIssue::InvalidRequest);
        }
        self.next_search = search;
        self.result = None;
        self.active = Some(Active {
            request,
            pending: None,
        });
        Ok(TerminalSearchId(search))
    }
    fn finish(&mut self, result: Result<rpc::TerminalSearchReply, TerminalSearchFailure>) {
        if let Some(active) = self.active.take() {
            self.result = Some(TerminalSearchResult {
                attachment: self.attachment.expect("active attachment"),
                search: TerminalSearchId(active.request.search),
                result,
            });
        }
    }
    pub fn take_result(&mut self) -> Option<TerminalSearchResult> {
        self.result.take()
    }
    pub fn cancel(&mut self) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        if let Some(id) = active.pending {
            self.cancellation = Some(id);
        }
        self.finish(Err(TerminalSearchFailure::Cancelled));
        true
    }
    pub fn take_requests(&mut self) -> Result<Vec<TerminalSearchOutbound>, TerminalSearchIssue> {
        let Some(connection) = self.attachment else {
            return Ok(Vec::new());
        };
        let mut effects = Vec::new();
        if let Some(id) = self.cancellation.take() {
            effects.push(TerminalSearchOutbound {
                connection,
                message: Message::Cancel { id },
            });
        }
        if let Some(active) = &mut self.active
            && active.pending.is_none()
        {
            let id = self
                .next_rpc
                .checked_add(1)
                .ok_or(TerminalSearchIssue::IdExhausted)?;
            let message = rpc::Search::request(id, &active.request)
                .map_err(|_| TerminalSearchIssue::MalformedReply)?;
            self.next_rpc = id;
            active.pending = Some(id);
            effects.push(TerminalSearchOutbound {
                connection,
                message,
            });
        }
        Ok(effects)
    }
    pub fn request_expired(
        &mut self,
        attachment: TerminalSearchAttachment,
        id: u64,
    ) -> Result<(), TerminalSearchIssue> {
        if self.attachment == Some(attachment)
            && self.active.as_ref().is_some_and(|a| a.pending == Some(id))
        {
            self.cancellation = Some(id);
            self.finish(Err(TerminalSearchFailure::Deadline));
        }
        Ok(())
    }
    pub fn receive(
        &mut self,
        attachment: TerminalSearchAttachment,
        message: Message,
    ) -> Result<(), TerminalSearchIssue> {
        if self.attachment != Some(attachment) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(TerminalSearchIssue::MalformedReply);
        };
        let Some(active) = &self.active else {
            return Ok(());
        };
        if active.pending != Some(id) {
            return Ok(());
        }
        match reply {
            Reply::Error(e) => self.finish(Err(TerminalSearchFailure::Remote(e))),
            Reply::Ok(value) => {
                let reply: rpc::TerminalSearchReply = serde_json::from_value(value)
                    .map_err(|_| TerminalSearchIssue::MalformedReply)?;
                if !reply.matches(&active.request) {
                    return Err(TerminalSearchIssue::MalformedReply);
                }
                self.finish(Ok(reply));
            }
        }
        Ok(())
    }
}
