//! Relay multiplexing after its own application protocol has been negotiated.
//! A connection has stream zero for control and as many concurrently live
//! resource streams as the direct network route. The client alone opens resource streams in ID order, starting at 1.
//! Each direction on each stream starts with WINDOW_BYTES credit. A receiver
//! returns credit only for bytes consumed or released by its stream owner.
//! Finish ends one sending direction. Reset ends both directions, and ResetAck
//! confirms that the peer has stopped sending frames for that stream.
//!
//! Wire fields use network byte order. A frame starts with a u32 count of the
//! following bytes, then a u8 kind and a u32 stream ID. Open (1), Finish (4),
//! Reset (5) and ResetAck (6) have no payload. Data (2) carries 1 to DATA_BYTES
//! bytes. Credit (3) carries a nonzero u32 byte count. A late Reset for a
//! retired stream still receives ResetAck.
//!
//! The connection owner serializes state changes with its outgoing frame order.
//! It queues returned reset acknowledgements ahead of any later stream opening.
//! It owns stream buffers, scheduling and control-stream lifetime.
//! Any invalid incoming frame is terminal for the connection.

use bytes::Bytes;
use std::{collections::BTreeMap, io};

mod driver;
pub(crate) use driver::start;
pub use driver::{Connection, Substream};
#[cfg(test)]
mod tests;
mod wire;
pub use wire::{read_frame, write_frame};

pub const DATA_BYTES: usize = 8 * 1024;
pub const WINDOW_BYTES: u32 = 32 * 1024;
pub const RESOURCE_STREAMS: usize = crate::DirectConnection::MAX_RESOURCE_STREAMS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub stream: u32,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Open,
    Data(Bytes),
    Credit(u32),
    Finish,
    Reset,
    ResetAck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Client,
    Runtime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// Apply the accepted frame to the relevant local stream.
    Deliver,
    /// An in-flight or terminal frame requires no action.
    Discard,
    /// Retire local I/O for this stream and send the reset acknowledgement.
    AcknowledgeReset(Frame),
}

struct Stream {
    send_credit: u32,
    receive_credit: u32,
    sent_finish: bool,
    received_finish: bool,
    resetting: bool,
}

impl Stream {
    fn new() -> Self {
        Self {
            send_credit: WINDOW_BYTES,
            receive_credit: WINDOW_BYTES,
            sent_finish: false,
            received_finish: false,
            resetting: false,
        }
    }

    fn complete(&self) -> bool {
        !self.resetting
            && self.sent_finish
            && self.received_finish
            && self.send_credit == WINDOW_BYTES
            && self.receive_credit == WINDOW_BYTES
    }
}

/// Credit and lifetime state for one authenticated relay connection.
/// Retains at most one fixed-size state record per live stream.
pub struct State {
    role: Role,
    highest_opened: u32,
    streams: BTreeMap<u32, Stream>,
}

impl State {
    pub fn new(role: Role) -> Self {
        Self {
            role,
            highest_opened: 0,
            streams: BTreeMap::from([(0, Stream::new())]),
        }
    }

    /// Open the next resource stream. Its ID is never reused.
    pub fn open(&mut self) -> io::Result<Frame> {
        if self.role != Role::Client
            || self.streams.get(&0).is_none_or(|control| {
                control.sent_finish || control.received_finish || control.resetting
            })
        {
            return Err(invalid_input("relay resource stream cannot be opened"));
        }
        if self.streams.len() > RESOURCE_STREAMS {
            return Err(would_block("relay resource streams are full"));
        }
        let stream = self
            .highest_opened
            .checked_add(1)
            .ok_or_else(|| invalid_input("relay stream IDs exhausted"))?;
        self.insert(stream);
        Ok(Frame {
            stream,
            kind: Kind::Open,
        })
    }

    /// Maximum bytes available in one outgoing data frame.
    pub fn send_capacity(&self, stream: u32) -> usize {
        self.streams
            .get(&stream)
            .filter(|state| !state.sent_finish && !state.resetting)
            .map_or(0, |state| DATA_BYTES.min(state.send_credit as usize))
    }

    /// Whether the connection still tracks the stream, including pending reset.
    pub fn is_live(&self, stream: u32) -> bool {
        self.streams.contains_key(&stream)
    }

    pub fn send(&mut self, stream: u32, data: Bytes) -> io::Result<Frame> {
        if data.is_empty() || data.len() > DATA_BYTES {
            return Err(invalid_input("invalid relay data length"));
        }
        let state = self.outgoing(stream)?;
        if state.sent_finish {
            return Err(invalid_input("relay stream writer finished"));
        }
        state.send_credit = state
            .send_credit
            .checked_sub(data.len() as u32)
            .ok_or_else(|| would_block("relay stream has insufficient credit"))?;
        Ok(Frame {
            stream,
            kind: Kind::Data(data),
        })
    }

    /// Return receive credit after the local stream owner consumes its bytes.
    pub fn consume(&mut self, stream: u32, bytes: u32) -> io::Result<Frame> {
        let state = self.outgoing(stream)?;
        state.receive_credit = grant(state.receive_credit, bytes)
            .ok_or_else(|| invalid_input("relay credit exceeds consumed bytes"))?;
        self.retire_finished(stream);
        Ok(Frame {
            stream,
            kind: Kind::Credit(bytes),
        })
    }

    pub fn finish(&mut self, stream: u32) -> io::Result<Frame> {
        let state = self.outgoing(stream)?;
        if state.sent_finish {
            return Err(invalid_input("relay stream writer finished"));
        }
        state.sent_finish = true;
        self.retire_finished(stream);
        Ok(Frame {
            stream,
            kind: Kind::Finish,
        })
    }

    pub fn reset(&mut self, stream: u32) -> io::Result<Frame> {
        self.outgoing(stream)?.resetting = true;
        Ok(Frame {
            stream,
            kind: Kind::Reset,
        })
    }

    /// Check an incoming frame before handing its data to a stream owner.
    pub fn receive(&mut self, frame: &Frame) -> io::Result<Received> {
        let stream = frame.stream;
        if frame.kind == Kind::Open {
            if self.role != Role::Runtime
                || self
                    .streams
                    .get(&0)
                    .is_none_or(|control| control.received_finish)
                || self.highest_opened.checked_add(1) != Some(stream)
                || self.streams.len() > RESOURCE_STREAMS
            {
                return Err(invalid_frame("invalid relay stream opening"));
            }
            self.insert(stream);
            return Ok(Received::Deliver);
        }
        if frame.kind == Kind::Reset && stream <= self.highest_opened {
            if self
                .streams
                .get(&stream)
                .is_some_and(|state| !state.resetting)
            {
                self.streams.remove(&stream);
            }
            return Ok(Received::AcknowledgeReset(Frame {
                stream,
                kind: Kind::ResetAck,
            }));
        }
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or_else(|| invalid_frame("unknown relay stream"))?;
        match &frame.kind {
            Kind::Data(data)
                if !state.received_finish && !data.is_empty() && data.len() <= DATA_BYTES =>
            {
                state.receive_credit = state
                    .receive_credit
                    .checked_sub(data.len() as u32)
                    .ok_or_else(|| invalid_frame("relay peer exceeded stream credit"))?;
            }
            Kind::Credit(bytes) => {
                state.send_credit = grant(state.send_credit, *bytes)
                    .ok_or_else(|| invalid_frame("invalid relay credit grant"))?;
            }
            Kind::Finish if !state.received_finish => state.received_finish = true,
            Kind::ResetAck if state.resetting => {
                self.streams.remove(&stream);
                return Ok(Received::Discard);
            }
            _ => return Err(invalid_frame("invalid frame for relay stream state")),
        }
        let discard = state.resetting;
        self.retire_finished(stream);
        Ok(if discard {
            Received::Discard
        } else {
            Received::Deliver
        })
    }

    fn insert(&mut self, stream: u32) {
        self.highest_opened = stream;
        self.streams.insert(stream, Stream::new());
    }

    fn retire_finished(&mut self, stream: u32) {
        if self.streams.get(&stream).is_some_and(Stream::complete) {
            self.streams.remove(&stream);
        }
    }

    fn outgoing(&mut self, stream: u32) -> io::Result<&mut Stream> {
        self.streams
            .get_mut(&stream)
            .filter(|state| !state.resetting)
            .ok_or_else(|| invalid_input("relay stream is closed"))
    }
}

fn grant(credit: u32, bytes: u32) -> Option<u32> {
    credit
        .checked_add(bytes)
        .filter(|total| bytes != 0 && *total <= WINDOW_BYTES)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_frame(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn would_block(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
