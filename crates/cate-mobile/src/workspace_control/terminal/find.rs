use super::mobile_terminal_highlights;
use cate_client::{
    TerminalSearchAttachment, TerminalSearchConnection, TerminalSearchFailure, TerminalSearchId,
};
use cate_protocol::{
    Message, RpcErrorCode,
    terminal_rpc::{TerminalSearchDirection, TerminalSelection, TerminalTextPoint},
    terminal_screen::{Cursor, Frame},
};
use std::{io, ops::Range, time::Duration};
use tokio::time::Instant;

const CAPACITY_RETRY_MS: [u64; 3] = [100, 200, 400];

#[derive(Clone, Copy)]
pub enum MobileTerminalFindState {
    Searching,
    Revealing,
    Found { wrapped: bool },
    NoMatches,
    Unavailable,
    OutputChanged,
}

#[derive(Clone)]
struct Match {
    cursor: Cursor,
    selection: TerminalSelection,
    wrapped: bool,
}

struct Search {
    id: TerminalSearchId,
    cursor: Cursor,
    direction: TerminalSearchDirection,
    origin: Option<TerminalTextPoint>,
    capacity_retries: usize,
    retry_at: Option<Instant>,
}

enum Outcome {
    Searching(Search),
    Revealing(Match),
    Found(Match, Vec<Range<u32>>),
    NoMatches(Cursor),
    Unavailable,
    OutputChanged,
}

#[derive(Default)]
pub(super) struct MobileTerminalFind {
    connection: TerminalSearchConnection,
    attachment: Option<TerminalSearchAttachment>,
    current: Option<(String, Outcome)>,
}

impl MobileTerminalFind {
    pub(super) fn attach(&mut self) -> io::Result<()> {
        self.attachment = Some(self.connection.attach().map_err(io::Error::other)?);
        Ok(())
    }

    pub(super) fn connection_lost(&mut self) {
        self.clear();
        if let Some(attachment) = self.attachment.take() {
            self.connection.connection_lost(attachment);
        }
    }

    pub(super) fn clear(&mut self) {
        self.connection.cancel();
        self.connection.take_result();
        self.current = None;
    }

    pub(super) fn cancel_search(&mut self, observed: &Cursor, query: &str) -> bool {
        if !matches!(&self.current, Some((current, Outcome::Searching(search)))
            if &search.cursor == observed && current == query)
        {
            return false;
        }
        self.clear();
        true
    }

    pub(super) fn can_begin(&self) -> bool {
        self.attachment.is_some()
            && !matches!(
                self.state(),
                Some(MobileTerminalFindState::Searching | MobileTerminalFindState::Revealing)
            )
    }

    pub(super) fn begin(
        &mut self,
        cursor: &Cursor,
        query: String,
        direction: TerminalSearchDirection,
    ) -> bool {
        if !self.can_begin() {
            return false;
        }
        let origin = match &self.current {
            Some((previous, Outcome::Found(found, _)))
                if previous == &query && &found.cursor == cursor =>
            {
                Some(found.selection.start)
            }
            _ => None,
        };
        let Ok(id) = self
            .connection
            .find(cursor.clone(), query.clone(), false, direction, origin)
        else {
            return false;
        };
        self.current = Some((
            query,
            Outcome::Searching(Search {
                id,
                cursor: cursor.clone(),
                direction,
                origin,
                capacity_retries: 0,
                retry_at: None,
            }),
        ));
        true
    }

    pub(super) fn state(&self) -> Option<MobileTerminalFindState> {
        use MobileTerminalFindState as State;
        Some(match &self.current.as_ref()?.1 {
            Outcome::Searching(_) => State::Searching,
            Outcome::Revealing(_) => State::Revealing,
            Outcome::Found(found, _) => State::Found {
                wrapped: found.wrapped,
            },
            Outcome::NoMatches(_) => State::NoMatches,
            Outcome::Unavailable => State::Unavailable,
            Outcome::OutputChanged => State::OutputChanged,
        })
    }

    pub(super) fn highlight(&self, displayed: &Cursor) -> Option<(&Cursor, &[Range<u32>])> {
        let Outcome::Found(found, ranges) = &self.current.as_ref()?.1 else {
            return None;
        };
        (&found.cursor == displayed && !ranges.is_empty())
            .then_some((&found.cursor, ranges.as_slice()))
    }

    pub(super) fn requests(&mut self) -> Vec<Message> {
        match self.connection.take_requests() {
            Ok(outbound) => outbound.into_iter().map(|item| item.message).collect(),
            Err(_) => {
                self.connection.cancel();
                self.connection.take_result();
                self.reveal_failed();
                Vec::new()
            }
        }
    }

    pub(super) fn receive(
        &mut self,
        message: Message,
        frame: Option<&Frame>,
        now: Instant,
    ) -> Option<u16> {
        let attachment = self.attachment?;
        if self.connection.receive(attachment, message).is_err() {
            self.connection.cancel();
            self.connection.take_result();
            self.reveal_failed();
            return None;
        }
        let result = self.connection.take_result()?;
        let state = &mut self.current.as_mut()?.1;
        let Outcome::Searching(search) = state else {
            return None;
        };
        if result.search != search.id || result.attachment != attachment {
            return None;
        }
        let Some(frame) = frame.filter(|frame| frame.cursor == search.cursor) else {
            *state = Outcome::OutputChanged;
            return None;
        };
        let reply = match &result.result {
            Ok(reply) => reply,
            Err(TerminalSearchFailure::Remote(error))
                if error.code == RpcErrorCode::ResourceExhausted
                    && let Some(&delay) = CAPACITY_RETRY_MS.get(search.capacity_retries) =>
            {
                search.capacity_retries += 1;
                search.retry_at = Some(now + Duration::from_millis(delay));
                return None;
            }
            Err(TerminalSearchFailure::Remote(error)) if error.code == RpcErrorCode::Conflict => {
                *state = Outcome::OutputChanged;
                return None;
            }
            Err(_) => {
                *state = Outcome::Unavailable;
                return None;
            }
        };
        if reply.found.is_none() {
            *state = Outcome::NoMatches(frame.cursor.clone());
            return None;
        }
        let Some(offset) = result.history_offset(frame) else {
            *state = Outcome::Unavailable;
            return None;
        };
        let mut cursor = frame.cursor.clone();
        cursor.viewport = offset;
        let selection = reply.found.as_ref().expect("validated match").clone();
        *state = Outcome::Revealing(Match {
            cursor,
            selection,
            wrapped: reply.wrapped,
        });
        Some(offset)
    }

    pub(super) fn retry_at(&mut self, now: Instant) -> Option<Instant> {
        let (query, Outcome::Searching(search)) = self.current.as_mut()? else {
            return None;
        };
        let at = search.retry_at?;
        if now < at {
            return Some(at);
        }
        search.retry_at = None;
        match self.connection.find(
            search.cursor.clone(),
            query.clone(),
            false,
            search.direction,
            search.origin,
        ) {
            Ok(id) => search.id = id,
            Err(_) => self.reveal_failed(),
        }
        None
    }

    pub(super) fn request_expired(&mut self, id: u64) {
        if let Some(attachment) = self.attachment {
            let _ = self.connection.request_expired(attachment, id);
            if self.connection.take_result().is_some() {
                self.reveal_failed();
            }
        }
    }

    pub(super) fn reveal_failed(&mut self) {
        if let Some((_, state)) = &mut self.current {
            *state = Outcome::Unavailable;
        }
    }

    pub(super) fn observe(&mut self, frame: Option<&Frame>, moving: bool) {
        let Some((_, state)) = &mut self.current else {
            return;
        };
        let current = frame.map(|frame| &frame.cursor);
        match state {
            Outcome::Searching(search) if current != Some(&search.cursor) => {
                self.connection.cancel();
                self.connection.take_result();
                *state = Outcome::OutputChanged;
            }
            Outcome::Revealing(_) if moving => {}
            Outcome::Revealing(found) => {
                *state = match frame {
                    Some(frame) if frame.cursor == found.cursor => Outcome::Found(
                        found.clone(),
                        mobile_terminal_highlights(frame, &found.selection),
                    ),
                    Some(_) => Outcome::OutputChanged,
                    None => Outcome::Unavailable,
                };
            }
            Outcome::Found(found, _) if current != Some(&found.cursor) => {
                *state = Outcome::OutputChanged;
            }
            Outcome::NoMatches(cursor) if current != Some(&*cursor) => {
                *state = Outcome::OutputChanged;
            }
            _ => {}
        }
    }
}
