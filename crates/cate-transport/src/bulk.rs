use crate::{Frame, FrameLimits, FrameReader, FrameWriter};
use bytes::{Bytes, BytesMut};
use cate_protocol::{BULK_CHUNK_BYTES, BULK_WINDOW_BYTES, BulkControl, BulkDescriptor, Message};
use sha2::{Digest, Sha256};
use std::{future::Future, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    time::{Instant, sleep_until, timeout_at},
};

const CHUNK_HEADER: usize = 16;
const CONTROL_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub struct BulkTransferLimits {
    pub max_bytes: u64,
    pub idle_timeout: Duration,
}
/// Dedicated resource framing. Composition must authorize the resource first;
/// metadata and this type do not grant admission.
pub struct BulkChannel<R, W> {
    reader: FrameReader<R>,
    writer: FrameWriter<W>,
}
impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> BulkChannel<R, W> {
    /// Retain prefetched bytes while lowering limits after negotiation/admission.
    pub fn from_parts(mut reader: FrameReader<R>, writer: FrameWriter<W>) -> io::Result<Self> {
        reader.restrict_limits(frame_limits())?;
        Ok(Self { reader, writer })
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn eof() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "bulk stream ended before verified completion",
    )
}
fn stalled() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "bulk transfer stalled")
}
fn deadline_after(duration: Duration) -> io::Result<Instant> {
    Instant::now().checked_add(duration).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "bulk deadline exceeds clock range",
        )
    })
}
async fn progress<T>(
    duration: Duration,
    work: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    timeout_at(deadline_after(duration)?, work)
        .await
        .map_err(|_| stalled())?
}
fn validate(descriptor: &BulkDescriptor, limits: BulkTransferLimits) -> io::Result<()> {
    if descriptor.id == 0 || descriptor.length > limits.max_bytes || limits.idle_timeout.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid bulk descriptor or limits",
        ));
    }
    deadline_after(limits.idle_timeout)?;
    Ok(())
}
fn frame(control: BulkControl) -> Frame {
    Frame::Control(Message::Bulk { control })
}
fn control(frame: Option<Frame>) -> io::Result<BulkControl> {
    match frame {
        Some(Frame::Control(Message::Bulk { control })) => Ok(control),
        None => Err(eof()),
        _ => Err(invalid("expected bulk control frame")),
    }
}
async fn write_control<W: AsyncWrite + Unpin>(
    writer: &mut FrameWriter<W>,
    control: BulkControl,
    limit: Duration,
) -> io::Result<()> {
    writer.enqueue(&frame(control))?;
    progress(limit, writer.flush()).await
}
fn packet(id: u64, offset: u64, data: &[u8]) -> Frame {
    let mut packet = BytesMut::with_capacity(CHUNK_HEADER + data.len());
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&offset.to_be_bytes());
    packet.extend_from_slice(data);
    Frame::Binary(packet.freeze())
}
fn unpack(packet: Bytes) -> io::Result<(u64, u64, Bytes)> {
    if packet.len() <= CHUNK_HEADER || packet.len() > CHUNK_HEADER + BULK_CHUNK_BYTES {
        return Err(invalid("invalid bulk chunk length"));
    }
    let id = u64::from_be_bytes(packet[..8].try_into().expect("eight ID bytes"));
    let offset = u64::from_be_bytes(packet[8..16].try_into().expect("eight offset bytes"));
    Ok((id, offset, packet.slice(CHUNK_HEADER..)))
}
fn frame_limits() -> FrameLimits {
    FrameLimits::new(CONTROL_BYTES, CHUNK_HEADER + BULK_CHUNK_BYTES)
        .expect("fixed bulk frame bounds")
}

/// Send a finite immutable source on an already admitted, dedicated byte stream.
/// The caller authorizes/binds the resource and supplies its expected digest.
/// Underlying reads/writes must be cancellation safe. Any failure/cancellation
/// terminates this transfer; discard the stream rather than resuming its framing.
pub async fn send_bulk<S, R>(
    stream: S,
    source: R,
    descriptor: BulkDescriptor,
    limits: BulkTransferLimits,
    cancel: impl Future<Output = ()>,
) -> io::Result<u64>
where
    S: AsyncRead + AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    let (read, write) = split(stream);
    BulkChannel::from_parts(FrameReader::new(read), FrameWriter::new(write))?
        .send(source, descriptor, limits, cancel)
        .await
}
impl<Reader: AsyncRead + Unpin, Writer: AsyncWrite + Unpin> BulkChannel<Reader, Writer> {
    pub fn send<R: AsyncRead + Unpin>(
        self,
        source: R,
        descriptor: BulkDescriptor,
        limits: BulkTransferLimits,
        cancel: impl Future<Output = ()>,
    ) -> impl Future<Output = io::Result<u64>> {
        self.send_with_progress(source, descriptor, limits, |_| {}, cancel)
    }

    /// Report cumulative bytes acknowledged by the receiver. The callback
    /// runs inline on the transfer task. Completion still requires digest
    /// verification and the final receipt.
    pub async fn send_with_progress<R: AsyncRead + Unpin>(
        self,
        source: R,
        descriptor: BulkDescriptor,
        limits: BulkTransferLimits,
        mut report: impl FnMut(u64),
        cancel: impl Future<Output = ()>,
    ) -> io::Result<u64> {
        validate(&descriptor, limits)?;
        let sending = async move {
            let Self {
                mut reader,
                mut writer,
            } = self;
            write_control(
                &mut writer,
                BulkControl::Offer {
                    descriptor: descriptor.clone(),
                },
                limits.idle_timeout,
            )
            .await?;
            let ready = progress(limits.idle_timeout, reader.next_frame()).await?;
            let window = match control(ready)? {
                BulkControl::Ready { id, window_bytes }
                    if id == descriptor.id
                        && window_bytes > 0
                        && window_bytes <= BULK_WINDOW_BYTES =>
                {
                    u64::from(window_bytes)
                }
                _ => return Err(invalid("invalid bulk ready/credit window")),
            };
            let mut source = source;
            let mut buffer = vec![0; BULK_CHUNK_BYTES];
            let mut hash = Sha256::new();
            let (mut sent, mut acknowledged) = (0u64, 0u64);
            let mut source_done = false;
            let (mut queued, mut finishing, mut completed) = (false, false, false);
            let mut deadline = deadline_after(limits.idle_timeout)?;
            loop {
                if completed && !queued {
                    return Ok(sent);
                }
                if source_done && !queued && acknowledged == descriptor.length && !finishing {
                    let digest: [u8; 32] = hash.clone().finalize().into();
                    if digest != descriptor.sha256 {
                        return Err(invalid("bulk source digest changed"));
                    }
                    writer.enqueue(&frame(BulkControl::Finish { id: descriptor.id }))?;
                    queued = true;
                    finishing = true;
                }
                let credit = window - (sent - acknowledged);
                let remaining = descriptor.length - sent;
                let capacity = if remaining == 0 {
                    1
                } else {
                    remaining.min(credit).min(BULK_CHUNK_BYTES as u64) as usize
                };
                tokio::select! {
                    _=sleep_until(deadline)=>return Err(stalled()),
                    received=reader.next_frame(),if !completed=> {
                        match control(received?)? {
                            BulkControl::Ack {id,through} if !finishing && id==descriptor.id && through>acknowledged && through<=sent=>{
                                acknowledged=through;
                                report(through);
                            }
                            BulkControl::Complete {id} if finishing && id==descriptor.id=>completed=true,
                            _=>return Err(invalid("invalid bulk acknowledgement")),
                        }
                        deadline=deadline_after(limits.idle_timeout)?;
                    }
                    result=writer.flush(),if queued=>{result?;queued=false;deadline=deadline_after(limits.idle_timeout)?;}
                    result=source.read(&mut buffer[..capacity]),if !queued && !source_done && capacity>0=> {
                        let count=result?;
                        if remaining==0 {
                            if count!=0 {return Err(invalid("bulk source exceeds declared length"));}
                            source_done=true;
                        } else {
                            if count==0 {return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"bulk source shorter than declared length"));}
                            hash.update(&buffer[..count]);writer.enqueue(&packet(descriptor.id,sent,&buffer[..count]))?;
                            sent+=count as u64;queued=true;
                        }
                        deadline=deadline_after(limits.idle_timeout)?;
                    }
                }
            }
        };
        tokio::select! {biased;()=cancel=>Err(io::Error::new(io::ErrorKind::Interrupted,"bulk transfer cancelled")),result=sending=>result}
    }
}

/// Receive into caller-owned staging. Only return the sink after exact length,
/// digest, sink flush and completion acknowledgement succeed. The owner must
/// publish/sync its resource separately; generic flush is not durable fsync.
pub async fn receive_bulk<S, W>(
    stream: S,
    sink: W,
    expected: BulkDescriptor,
    limits: BulkTransferLimits,
    cancel: impl Future<Output = ()>,
) -> io::Result<W>
where
    S: AsyncRead + AsyncWrite + Unpin,
    W: AsyncWrite + Unpin,
{
    let (read, write) = split(stream);
    BulkChannel::from_parts(FrameReader::new(read), FrameWriter::new(write))?
        .receive(sink, expected, limits, cancel)
        .await
}

/// Verify and flush staging, then transfer it to its owner before acknowledging
/// completion. The callback must retain committed state independently of this
/// transfer. Complete is sent only after the callback succeeds. Once committed,
/// cancellation or acknowledgement failure does not roll back the resource;
/// an error result can have a committed outcome. Retry ambiguous operations
/// with their original application operation key.
/// The callback shares the progress deadline and cancellation. Owners must keep
/// leases through any native work that continues after its future is dropped.
pub async fn receive_bulk_and_commit<S, W, Commit>(
    stream: S,
    sink: W,
    expected: BulkDescriptor,
    limits: BulkTransferLimits,
    commit: impl FnOnce(W) -> Commit,
    cancel: impl Future<Output = ()>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    W: AsyncWrite + Unpin,
    Commit: Future<Output = io::Result<()>>,
{
    let (read, write) = split(stream);
    BulkChannel::from_parts(FrameReader::new(read), FrameWriter::new(write))?
        .receive_and_commit(sink, expected, limits, commit, cancel)
        .await
}
impl<Reader: AsyncRead + Unpin, Writer: AsyncWrite + Unpin> BulkChannel<Reader, Writer> {
    pub fn receive<W: AsyncWrite + Unpin>(
        self,
        sink: W,
        expected: BulkDescriptor,
        limits: BulkTransferLimits,
        cancel: impl Future<Output = ()>,
    ) -> impl Future<Output = io::Result<W>> {
        self.receive_with_progress(sink, expected, limits, |_| {}, cancel)
    }

    /// Report cumulative bytes accepted and flushed by the staging sink.
    /// The callback runs inline before the digest and final receipt complete.
    pub fn receive_with_progress<W: AsyncWrite + Unpin>(
        self,
        sink: W,
        expected: BulkDescriptor,
        limits: BulkTransferLimits,
        report: impl FnMut(u64),
        cancel: impl Future<Output = ()>,
    ) -> impl Future<Output = io::Result<W>> {
        self.receive_with_completion(
            sink,
            expected,
            limits,
            |sink| std::future::ready(Ok(sink)),
            report,
            cancel,
        )
    }

    /// Owner commit runs only after verified length, digest and sink flush, and
    /// before Complete. It shares the transfer progress deadline/cancellation.
    /// See [`receive_bulk_and_commit`] for publication and retry requirements.
    pub async fn receive_and_commit<W, Commit>(
        self,
        sink: W,
        expected: BulkDescriptor,
        limits: BulkTransferLimits,
        commit: impl FnOnce(W) -> Commit,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<()>
    where
        W: AsyncWrite + Unpin,
        Commit: Future<Output = io::Result<()>>,
    {
        self.receive_with_completion(sink, expected, limits, commit, |_| {}, cancel)
            .await
    }

    async fn receive_with_completion<W, T, Commit>(
        self,
        sink: W,
        expected: BulkDescriptor,
        limits: BulkTransferLimits,
        commit: impl FnOnce(W) -> Commit,
        mut report: impl FnMut(u64),
        cancel: impl Future<Output = ()>,
    ) -> io::Result<T>
    where
        W: AsyncWrite + Unpin,
        Commit: Future<Output = io::Result<T>>,
    {
        validate(&expected, limits)?;
        let receiving = async move {
            let Self {
                mut reader,
                mut writer,
            } = self;
            let offer = progress(limits.idle_timeout, reader.next_frame()).await?;
            match control(offer)? {
                BulkControl::Offer { descriptor } if descriptor == expected => {}
                _ => return Err(invalid("bulk offer does not match the expected resource")),
            }
            write_control(
                &mut writer,
                BulkControl::Ready {
                    id: expected.id,
                    window_bytes: BULK_WINDOW_BYTES,
                },
                limits.idle_timeout,
            )
            .await?;
            let mut sink = sink;
            let mut received = 0u64;
            let mut hash = Sha256::new();
            loop {
                let incoming = progress(limits.idle_timeout, reader.next_frame()).await?;
                match incoming {
                    Some(Frame::Binary(bytes)) => {
                        let (id, offset, data) = unpack(bytes)?;
                        if id != expected.id
                            || offset != received
                            || data.len() as u64 > expected.length - received
                        {
                            return Err(invalid("bulk chunk identity, offset or length mismatch"));
                        }
                        progress(limits.idle_timeout, async {
                            sink.write_all(&data).await?;
                            sink.flush().await
                        })
                        .await?;
                        hash.update(&data);
                        received += data.len() as u64;
                        report(received);
                        write_control(
                            &mut writer,
                            BulkControl::Ack {
                                id: expected.id,
                                through: received,
                            },
                            limits.idle_timeout,
                        )
                        .await?;
                    }
                    Some(Frame::Control(Message::Bulk {
                        control: BulkControl::Finish { id },
                    })) if id == expected.id => {
                        let digest: [u8; 32] = hash.finalize().into();
                        if received != expected.length || digest != expected.sha256 {
                            return Err(invalid("bulk completion length or digest mismatch"));
                        }
                        progress(limits.idle_timeout, sink.flush()).await?;
                        let committed = progress(limits.idle_timeout, commit(sink)).await?;
                        write_control(
                            &mut writer,
                            BulkControl::Complete { id },
                            limits.idle_timeout,
                        )
                        .await?;
                        return Ok(committed);
                    }
                    None => return Err(eof()),
                    _ => return Err(invalid("unexpected bulk frame")),
                }
            }
        };
        tokio::select! {biased;()=cancel=>Err(io::Error::new(io::ErrorKind::Interrupted,"bulk transfer cancelled")),result=receiving=>result}
    }
}
