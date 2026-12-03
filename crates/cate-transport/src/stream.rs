use crate::{Decoder, Frame, FrameLimits, encode};
use bytes::{Buf, Bytes};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Bounded byte-stream reader. Dropping a pending `next_frame` future preserves
/// buffered bytes and decoder progress. The underlying read must be cancel safe.
pub struct FrameReader<R> {
    reader: R,
    decoder: Decoder,
    buffer: Box<[u8]>,
    start: usize,
    end: usize,
    eof: bool,
    failed: bool,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    /// Replace the I/O wrapper while preserving the decoder and prefetched bytes.
    pub fn map_io<T>(self, wrap: impl FnOnce(R) -> T) -> FrameReader<T> {
        FrameReader {
            reader: wrap(self.reader),
            decoder: self.decoder,
            buffer: self.buffer,
            start: self.start,
            end: self.end,
            eof: self.eof,
            failed: self.failed,
        }
    }

    /// Lower policy at a frame boundary, preserving unread prefetched bytes.
    pub fn restrict_limits(&mut self, limits: FrameLimits) -> io::Result<()> {
        self.decoder
            .restrict_limits(limits)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }
    pub fn new(reader: R) -> Self {
        Self::with_limits(reader, FrameLimits::default())
    }
    pub fn with_limits(reader: R, limits: FrameLimits) -> Self {
        Self {
            reader,
            decoder: Decoder::with_limits(limits),
            // Keep negotiation futures small when returning a live reader.
            buffer: vec![0; 8192].into_boxed_slice(),
            start: 0,
            end: 0,
            eof: false,
            failed: false,
        }
    }

    /// Return `None` only at a clean EOF. I/O or framing errors are terminal.
    pub async fn next_frame(&mut self) -> io::Result<Option<Frame>> {
        if self.failed {
            return Err(io::Error::other("frame reader has failed"));
        }
        let result = self.read_next().await;
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    async fn read_next(&mut self) -> io::Result<Option<Frame>> {
        loop {
            if self.start < self.end {
                let (used, frame) = self
                    .decoder
                    .push(&self.buffer[self.start..self.end])
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                self.start += used;
                if let Some(frame) = frame {
                    return Ok(Some(frame));
                }
            }
            if self.eof {
                return Ok(None);
            }
            self.start = 0;
            self.end = 0;
            self.end = self.reader.read(&mut self.buffer).await?;
            if self.end == 0 {
                self.eof = true;
                self.decoder
                    .finish()
                    .map_err(|error| io::Error::new(io::ErrorKind::UnexpectedEof, error))?;
                return Ok(None);
            }
        }
    }
}

/// Byte-stream writer with exactly one pending frame. Enqueue is synchronous;
/// flush progress survives cancellation, so callers never resend a partial frame.
/// Underlying `write` and `flush` implementations must be cancel safe.
pub struct FrameWriter<W> {
    writer: W,
    pending: Bytes,
    needs_flush: bool,
    failed: bool,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub(crate) async fn shutdown(&mut self) -> io::Result<()> {
        self.flush().await?;
        self.writer.shutdown().await
    }

    /// Replace the I/O wrapper while preserving any pending write.
    pub fn map_io<T>(self, wrap: impl FnOnce(W) -> T) -> FrameWriter<T> {
        FrameWriter {
            writer: wrap(self.writer),
            pending: self.pending,
            needs_flush: self.needs_flush,
            failed: self.failed,
        }
    }

    pub fn new(writer: W) -> Self {
        Self {
            writer,
            pending: Bytes::new(),
            needs_flush: false,
            failed: false,
        }
    }

    /// Reject another frame until the previous one is completely flushed.
    /// Encoding failure leaves the writer available for another frame.
    pub fn enqueue(&mut self, frame: &Frame) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("frame writer has failed"));
        }
        if self.needs_flush {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "a frame is already pending",
            ));
        }
        self.pending =
            encode(frame).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.needs_flush = true;
        Ok(())
    }

    pub async fn flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("frame writer has failed"));
        }
        let result = self.flush_pending().await;
        if result.is_err() {
            self.failed = true;
            self.pending = Bytes::new();
        }
        result
    }

    async fn flush_pending(&mut self) -> io::Result<()> {
        if !self.needs_flush {
            return Ok(());
        }
        while !self.pending.is_empty() {
            let written = self.writer.write(&self.pending).await?;
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write pending frame",
                ));
            }
            self.pending.advance(written);
        }
        self.writer.flush().await?;
        self.needs_flush = false;
        Ok(())
    }
}
