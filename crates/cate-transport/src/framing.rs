use bytes::{Bytes, BytesMut};
use cate_protocol::Message;
use std::{
    error::Error,
    fmt,
    io::{self, Write},
};

const HEADER_LEN: usize = 5;
const CONTROL: u8 = 1;
const BINARY: u8 = 2;
const MAX_CONTROL: usize = cate_protocol::MAX_CONTROL_BYTES;
const MAX_BINARY: usize = 8 * 1024 * 1024;

/// A resource protocol may lower limits before buffering a declared payload.
#[derive(Debug, Clone, Copy)]
pub struct FrameLimits {
    control: usize,
    binary: usize,
}
impl Default for FrameLimits {
    fn default() -> Self {
        Self {
            control: MAX_CONTROL,
            binary: MAX_BINARY,
        }
    }
}
impl FrameLimits {
    pub fn new(control: usize, binary: usize) -> Result<Self, FrameError> {
        if control == 0 || control > MAX_CONTROL || binary == 0 || binary > MAX_BINARY {
            return Err(FrameError::InvalidLimits);
        }
        Ok(Self { control, binary })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Control(Message),
    Binary(Bytes),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    UnknownKind,
    TooLarge,
    InvalidControl,
    Truncated,
    Failed,
    InvalidLimits,
    BoundaryRequired,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownKind => "unknown frame kind",
            Self::TooLarge => "frame exceeds payload limit",
            Self::InvalidControl => "invalid control message",
            Self::Truncated => "truncated frame",
            Self::Failed => "decoder must be discarded after a framing error",
            Self::InvalidLimits => {
                "frame limits must be positive and cannot exceed protocol limits"
            }
            Self::BoundaryRequired => "frame limits can change only between frames",
        })
    }
}
impl Error for FrameError {}

fn limit(kind: u8) -> Result<usize, FrameError> {
    match kind {
        CONTROL => Ok(MAX_CONTROL),
        BINARY => Ok(MAX_BINARY),
        _ => Err(FrameError::UnknownKind),
    }
}

#[derive(Default)]
struct ControlWriter {
    bytes: Vec<u8>,
    too_large: bool,
}

impl Write for ControlWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_CONTROL - self.bytes.len() {
            self.too_large = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "control frame exceeds payload limit",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Encode the same length-delimited format used on every byte-stream transport.
pub fn encode(frame: &Frame) -> Result<Bytes, FrameError> {
    let (kind, payload) = match frame {
        Frame::Control(message) => {
            let mut writer = ControlWriter::default();
            if serde_json::to_writer(&mut writer, message).is_err() {
                return Err(if writer.too_large {
                    FrameError::TooLarge
                } else {
                    FrameError::InvalidControl
                });
            }
            (CONTROL, Bytes::from(writer.bytes))
        }
        Frame::Binary(payload) => (BINARY, payload.clone()),
    };
    if payload.len() > limit(kind)? {
        return Err(FrameError::TooLarge);
    }
    let mut encoded = BytesMut::with_capacity(HEADER_LEN + payload.len());
    encoded.extend_from_slice(&[kind]);
    encoded.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    encoded.extend_from_slice(&payload);
    Ok(encoded.freeze())
}

/// Incremental decoder retaining at most one bounded payload. No I/O or tasks.
/// A framing error is terminal: a connection must not attempt resynchronization.
#[derive(Debug, Default)]
pub struct Decoder {
    header: [u8; HEADER_LEN],
    header_len: usize,
    payload: BytesMut,
    failed: bool,
    limits: FrameLimits,
}

impl Decoder {
    pub fn restrict_limits(&mut self, limits: FrameLimits) -> Result<(), FrameError> {
        if self.failed {
            return Err(FrameError::Failed);
        }
        if self.header_len != 0 {
            return Err(FrameError::BoundaryRequired);
        }
        if limits.control > self.limits.control || limits.binary > self.limits.binary {
            return Err(FrameError::InvalidLimits);
        }
        self.limits = limits;
        Ok(())
    }
    pub fn with_limits(limits: FrameLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }
    /// Consume only through the next frame, leaving subsequent bytes to the
    /// caller. This lets the connection apply backpressure between frames.
    /// An empty input may yield no progress; nonempty valid input always advances.
    pub fn push(&mut self, input: &[u8]) -> Result<(usize, Option<Frame>), FrameError> {
        if self.failed {
            return Err(FrameError::Failed);
        }
        let result = self.decode(input);
        if result.is_err() {
            self.failed = true;
            self.payload = BytesMut::new();
        }
        result
    }

    fn decode(&mut self, input: &[u8]) -> Result<(usize, Option<Frame>), FrameError> {
        let copied = (HEADER_LEN - self.header_len).min(input.len());
        self.header[self.header_len..self.header_len + copied].copy_from_slice(&input[..copied]);
        self.header_len += copied;
        if self.header_len < HEADER_LEN {
            return Ok((copied, None));
        }
        let kind = self.header[0];
        let length =
            u32::from_be_bytes(self.header[1..].try_into().expect("four length bytes")) as usize;
        let maximum = match kind {
            CONTROL => self.limits.control,
            BINARY => self.limits.binary,
            _ => return Err(FrameError::UnknownKind),
        };
        if length > maximum {
            return Err(FrameError::TooLarge);
        }
        let remaining = &input[copied..];
        let take = (length - self.payload.len()).min(remaining.len());
        self.payload.extend_from_slice(&remaining[..take]);
        if self.payload.len() < length {
            return Ok((copied + take, None));
        }
        let payload = self.payload.split().freeze();
        let frame = match kind {
            CONTROL => Frame::Control(
                cate_protocol::decode_json(&payload).map_err(|_| FrameError::InvalidControl)?,
            ),
            BINARY => Frame::Binary(payload),
            _ => return Err(FrameError::UnknownKind),
        };
        self.header_len = 0;
        Ok((copied + take, Some(frame)))
    }

    /// Check end-of-stream. Call only once the transport reports EOF.
    pub fn finish(&mut self) -> Result<(), FrameError> {
        if self.failed {
            return Err(FrameError::Failed);
        }
        if self.header_len != 0 {
            self.failed = true;
            self.payload = BytesMut::new();
            return Err(FrameError::Truncated);
        }
        Ok(())
    }
}
