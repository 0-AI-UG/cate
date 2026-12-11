use cate_client::{
    TerminalSelectionAnchor, TerminalTextBulkFetch, TerminalTextConnection, TerminalTextReadId,
    TerminalTextRetry,
};
use cate_protocol::{
    Message,
    terminal_rpc::{TerminalSelectionKind, TerminalTextTarget},
    terminal_screen::{Cursor, Frame},
};
use tokio::time::Instant;

pub enum MobileTerminalCopyResult {
    Copied(String),
    Unavailable,
}

struct CopyRequest {
    view: u64,
    cursor: Cursor,
    read: TerminalTextReadId,
}

#[derive(Default)]
pub(super) struct MobileTerminalCopy {
    connection: TerminalTextConnection,
    request: Option<CopyRequest>,
    retry: Option<(TerminalTextRetry, Instant)>,
}

impl MobileTerminalCopy {
    pub(super) fn attach(&mut self) -> std::io::Result<()> {
        self.connection.attach().map_err(std::io::Error::other)?;
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        self.disable();
        self.cancel();
    }

    fn disable(&mut self) {
        // A failed copy or release must not interrupt the workspace/screen.
        // Retire only this lane until the next attachment.
        if let Some(attachment) = self.connection.attachment() {
            self.connection.connection_lost(attachment);
        }
        self.retry = None;
    }

    pub(super) fn observe(&mut self, source: Option<(u64, &Cursor)>) {
        if let Some(request) = &self.request
            && source != Some((request.view, &request.cursor))
        {
            self.cancel();
        }
    }

    pub(super) fn cancel(&mut self) {
        self.request = None;
        self.connection.cancel();
        self.connection.take_result();
    }

    pub(super) fn can_begin(&self) -> bool {
        self.request.is_none() && self.connection.attachment().is_some() && !self.connection.busy()
    }

    pub(super) fn begin(&mut self, view: u64, frame: &Frame, observed: &Cursor) -> bool {
        if !self.can_begin() || frame.metadata.blocked {
            return false;
        }
        let selection = || {
            let start = TerminalSelectionAnchor::observe(frame, observed, 0, 0)?;
            let end = start.at_cell(frame.size.rows - 1, frame.size.cols - 1)?;
            start.select_to(&end, TerminalSelectionKind::Visible)
        };
        let Ok((cursor, selection)) = selection() else {
            return false;
        };
        let Ok(read) = self.connection.read(cursor.clone(), selection) else {
            return false;
        };
        self.request = Some(CopyRequest { view, cursor, read });
        true
    }

    pub(super) fn take(
        &mut self,
        view: u64,
        observed: &Cursor,
    ) -> Option<MobileTerminalCopyResult> {
        let request = self.request.as_ref()?;
        if request.view != view || &request.cursor != observed {
            return None;
        }
        let read = request.read;
        let result = self.connection.take_result();
        if result.is_none() && self.connection.attachment().is_some() {
            return None;
        }
        self.request = None;
        Some(match result {
            Some(result)
                if result.read == read
                    && matches!(&result.target, TerminalTextTarget::Observed { cursor, .. } if cursor == observed) =>
            {
                match result.result {
                    Ok(bytes) => MobileTerminalCopyResult::Copied(bytes.text),
                    Err(_) => MobileTerminalCopyResult::Unavailable,
                }
            }
            _ => MobileTerminalCopyResult::Unavailable,
        })
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        match self.connection.take_requests() {
            Ok(outbound) => outbound.into_iter().map(|item| item.message).collect(),
            Err(_) => {
                self.disable();
                Vec::new()
            }
        }
    }

    pub(super) fn receive(&mut self, message: Message) {
        if let Some(attachment) = self.connection.attachment()
            && self.connection.receive(attachment, message).is_err()
        {
            self.disable();
        }
    }

    pub(super) fn request_expired(&mut self, id: u64) {
        if let Some(attachment) = self.connection.attachment()
            && self.connection.request_expired(attachment, id).is_err()
        {
            self.disable();
        }
    }

    pub(super) fn take_bulk_fetch(&mut self) -> Option<TerminalTextBulkFetch> {
        self.connection.take_bulk_fetch()
    }

    pub(super) fn complete_bulk_fetch(
        &mut self,
        fetch: &TerminalTextBulkFetch,
        bytes: Option<Vec<u8>>,
    ) {
        if let Some(bytes) = bytes
            && self.connection.complete_bulk_fetch(fetch, bytes).is_ok()
        {
            return;
        }
        self.connection.fail_bulk_fetch(fetch);
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        if let Some((retry, at)) = self.retry
            && (!self.connection.is_retry_current(retry) || at <= now)
        {
            self.connection.retry_ready(retry);
            self.retry = None;
        }
        if self.retry.is_none() {
            self.retry = self
                .connection
                .take_retry()
                .map(|retry| (retry, now + retry.delay));
        }
        self.retry.map(|(_, at)| at)
    }
}
