use super::{Frame, Kind, Received, Role, State, read_frame, write_frame};
use bytes::Bytes;
use std::{
    collections::{BTreeMap, VecDeque},
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf, split},
    sync::Notify,
    task::JoinHandle,
};

const CONTROL_QUEUE: usize = 8;

/// Owner of one running multiplexed relay connection. Dropping it cancels
/// its I/O task and wakes every substream.
pub struct Connection {
    shared: Arc<Shared>,
    task: JoinHandle<io::Result<()>>,
}

impl Connection {
    /// Open a client-initiated resource, waiting for room if both are live.
    pub async fn open(&mut self) -> io::Result<Substream> {
        poll_fn(|cx| {
            let mut inner = self.shared.lock();
            if inner.closed {
                return Poll::Ready(Err(closed()));
            }
            if inner.controls.len() < CONTROL_QUEUE {
                match inner.state.open() {
                    Ok(frame) => {
                        let stream = inner.create(frame.stream, &self.shared);
                        inner.controls.push_back(frame);
                        self.shared.output.notify_one();
                        return Poll::Ready(Ok(stream));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Poll::Ready(Err(error)),
                }
            }
            inner.management = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// Accept the next client-initiated resource on the runtime side.
    pub async fn accept(&mut self) -> io::Result<Substream> {
        poll_fn(|cx| {
            let mut inner = self.shared.lock();
            if inner.role != Role::Runtime {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "only the runtime accepts relay resources",
                )));
            }
            if inner.closed {
                return Poll::Ready(Err(closed()));
            }
            if let Some(id) = inner.incoming.pop_front() {
                let pipe = inner.pipes[&id].clone();
                return Poll::Ready(Ok(Substream {
                    id,
                    shared: self.shared.clone(),
                    pipe,
                }));
            }
            inner.management = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// Cancel all I/O and join the connection task before returning.
    pub async fn close(mut self) -> io::Result<()> {
        self.shared.close();
        (&mut self.task).await.map_err(io::Error::other)?
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.close();
        self.task.abort();
    }
}

/// A logical relay stream. Dropping an unfinished stream requests a reset.
pub struct Substream {
    id: u32,
    shared: Arc<Shared>,
    pipe: Arc<Mutex<Pipe>>,
}

impl Substream {
    pub fn id(&self) -> u32 {
        self.id
    }
}

impl AsyncRead for Substream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let inner = self.shared.lock();
        let mut pipe = self.pipe.lock().expect("relay pipe lock");
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let available = pipe.received.len().min(out.remaining());
        if available != 0 {
            let (front, back) = pipe.received.as_slices();
            let first = available.min(front.len());
            out.put_slice(&front[..first]);
            out.put_slice(&back[..available - first]);
            pipe.received.drain(..available);
            if !pipe.reset {
                pipe.credit += available as u32;
                self.shared.output.notify_one();
            }
            return Poll::Ready(Ok(()));
        }
        if pipe.reset {
            return Poll::Ready(Err(reset()));
        }
        if pipe.read_finished {
            return Poll::Ready(Ok(()));
        }
        if inner.closed {
            return Poll::Ready(Err(closed()));
        }
        pipe.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl AsyncWrite for Substream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        input: &[u8],
    ) -> Poll<io::Result<usize>> {
        let inner = self.shared.lock();
        let mut pipe = self.pipe.lock().expect("relay pipe lock");
        ensure_writer(&inner, &pipe)?;
        if pipe.finish_requested {
            return Poll::Ready(Err(closed()));
        }
        if input.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let available = inner.state.send_capacity(self.id).min(input.len());
        if available == 0 || pipe.in_flight || pipe.pending.is_some() {
            pipe.writer = Some(cx.waker().clone());
            return Poll::Pending;
        }
        pipe.pending = Some(Bytes::copy_from_slice(&input[..available]));
        self.shared.output.notify_one();
        Poll::Ready(Ok(available))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let inner = self.shared.lock();
        let mut pipe = self.pipe.lock().expect("relay pipe lock");
        if pipe.write_lost {
            return Poll::Ready(Err(if pipe.reset { reset() } else { closed() }));
        }
        if pipe.in_flight && inner.closed {
            return Poll::Ready(Err(closed()));
        }
        wait_write(&mut pipe, cx, false)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let inner = self.shared.lock();
        let mut pipe = self.pipe.lock().expect("relay pipe lock");
        if pipe.finish_written {
            return Poll::Ready(Ok(()));
        }
        ensure_writer(&inner, &pipe)?;
        pipe.finish_requested = true;
        self.shared.output.notify_one();
        wait_write(&mut pipe, cx, true)
    }
}

impl Drop for Substream {
    fn drop(&mut self) {
        let inner = self.shared.lock();
        let mut pipe = self.pipe.lock().expect("relay pipe lock");
        if !inner.closed
            && inner.state.is_live(self.id)
            && !pipe.reset
            && !(pipe.read_finished && pipe.received.is_empty() && pipe.finish_written)
        {
            pipe.cancel = true;
            pipe.received = VecDeque::new();
            pipe.pending = None;
            self.shared.output.notify_one();
        }
    }
}

fn ensure_writer(inner: &Inner, pipe: &Pipe) -> io::Result<()> {
    if pipe.reset {
        return Err(reset());
    }
    if inner.closed {
        return Err(closed());
    }
    Ok(())
}

fn wait_write(pipe: &mut Pipe, cx: &Context<'_>, finishing: bool) -> Poll<io::Result<()>> {
    if !pipe.in_flight && pipe.pending.is_none() && (!finishing || pipe.finish_written) {
        Poll::Ready(Ok(()))
    } else {
        pipe.writer = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[derive(Default)]
struct Pipe {
    received: VecDeque<u8>,
    pending: Option<Bytes>,
    credit: u32,
    in_flight: bool,
    write_lost: bool,
    read_finished: bool,
    finish_requested: bool,
    finish_started: bool,
    finish_written: bool,
    cancel: bool,
    reset: bool,
    reader: Option<Waker>,
    writer: Option<Waker>,
}

struct Shared {
    inner: Mutex<Inner>,
    output: Notify,
    control_space: Notify,
    shutdown: Notify,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("relay connection lock")
    }

    fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        for pipe in inner.pipes.values().chain(inner.flushing.iter()) {
            let mut pipe = pipe.lock().expect("relay pipe lock");
            pipe.write_lost |= pipe.pending.take().is_some() || pipe.in_flight;
            pipe.received.clear();
            wake(&mut pipe.reader);
            wake(&mut pipe.writer);
        }
        inner.controls.clear();
        inner.incoming.clear();
        wake(&mut inner.management);
        self.shutdown.notify_one();
    }
}

struct Inner {
    role: Role,
    state: State,
    pipes: BTreeMap<u32, Arc<Mutex<Pipe>>>,
    controls: VecDeque<Frame>,
    incoming: VecDeque<u32>,
    flushing: Option<Arc<Mutex<Pipe>>>,
    last_sent: u32,
    management: Option<Waker>,
    closed: bool,
}

impl Inner {
    fn insert(&mut self, id: u32) -> Arc<Mutex<Pipe>> {
        let pipe = Arc::new(Mutex::new(Pipe::default()));
        self.pipes.insert(id, pipe.clone());
        pipe
    }

    fn create(&mut self, id: u32, shared: &Arc<Shared>) -> Substream {
        Substream {
            id,
            shared: shared.clone(),
            pipe: self.insert(id),
        }
    }

    fn retire(&mut self, id: u32) {
        if !self.state.is_live(id) && self.pipes.remove(&id).is_some() {
            self.incoming.retain(|pending| *pending != id);
            wake(&mut self.management);
        }
    }

    fn receive(&mut self, frame: Frame) -> io::Result<()> {
        let id = frame.stream;
        match self.state.receive(&frame)? {
            Received::Deliver => self.deliver(frame),
            Received::AcknowledgeReset(ack) => {
                if let Some(pipe) = self.pipes.get(&id) {
                    let mut pipe = pipe.lock().expect("relay pipe lock");
                    pipe.reset = true;
                    pipe.write_lost |= pipe.pending.take().is_some();
                    // Keep bytes already received before the ordered Reset.
                    // A flushed final response remains readable ahead of it.
                    wake(&mut pipe.reader);
                    wake(&mut pipe.writer);
                }
                self.controls.push_back(ack);
            }
            Received::Discard => {}
        }
        self.retire(id);
        Ok(())
    }

    fn deliver(&mut self, frame: Frame) {
        if frame.kind == Kind::Open {
            self.insert(frame.stream);
            self.incoming.push_back(frame.stream);
            wake(&mut self.management);
            return;
        }
        let Some(pipe) = self.pipes.get(&frame.stream) else {
            return;
        };
        let mut pipe = pipe.lock().expect("relay pipe lock");
        match frame.kind {
            Kind::Data(data) if !pipe.cancel => {
                pipe.received.extend(data);
                wake(&mut pipe.reader);
            }
            Kind::Finish => {
                pipe.read_finished = true;
                wake(&mut pipe.reader);
            }
            Kind::Credit(_) => wake(&mut pipe.writer),
            _ => {}
        }
    }

    fn next(&mut self, shared: &Shared) -> io::Result<Option<Frame>> {
        if let Some(frame) = self.controls.pop_front() {
            shared.control_space.notify_one();
            wake(&mut self.management);
            return Ok(Some(frame));
        }
        use std::ops::Bound::{Excluded, Unbounded};
        let mut ordered = self
            .pipes
            .range((Excluded(self.last_sent), Unbounded))
            .chain(self.pipes.range(..=self.last_sent));
        let selected = ordered.find_map(|(&id, pipe)| {
            let pending = {
                let pipe = pipe.lock().expect("relay pipe lock");
                !pipe.reset
                    && (pipe.cancel
                        || pipe.credit != 0
                        || pipe.pending.is_some()
                        || (pipe.finish_requested && !pipe.finish_started))
            };
            pending.then(|| (id, pipe.clone()))
        });
        let Some((id, pipe)) = selected else {
            return Ok(None);
        };
        self.last_sent = id;
        let mut entry = pipe.lock().expect("relay pipe lock");
        let (frame, completing) = if entry.cancel {
            entry.reset = true;
            (self.state.reset(id)?, false)
        } else if entry.credit != 0 {
            (
                self.state.consume(id, std::mem::take(&mut entry.credit))?,
                false,
            )
        } else if let Some(data) = entry.pending.take() {
            entry.in_flight = true;
            (self.state.send(id, data)?, true)
        } else {
            entry.finish_started = true;
            entry.in_flight = true;
            (self.state.finish(id)?, true)
        };
        drop(entry);
        if completing {
            self.flushing = Some(pipe);
        }
        self.retire(id);
        Ok(Some(frame))
    }
}

pub(crate) fn start<S>(stream: S, role: Role) -> (Connection, Substream)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            role,
            state: State::new(role),
            pipes: BTreeMap::new(),
            controls: VecDeque::new(),
            incoming: VecDeque::new(),
            flushing: None,
            last_sent: 0,
            management: None,
            closed: false,
        }),
        output: Notify::new(),
        control_space: Notify::new(),
        shutdown: Notify::new(),
    });
    let control = shared.lock().create(0, &shared);
    let guard = DriverGuard(shared.clone());
    let task = tokio::spawn(async move {
        let (read, write) = split(stream);
        tokio::select! {
            biased;
            _ = guard.0.shutdown.notified() => Ok(()),
            result = drive_reader(read, &guard.0) => result,
            result = drive_writer(write, &guard.0) => result,
        }
    });
    (Connection { shared, task }, control)
}

struct DriverGuard(Arc<Shared>);

impl Drop for DriverGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

async fn drive_reader(mut io: impl AsyncRead + Unpin, shared: &Shared) -> io::Result<()> {
    while let Some(frame) = read_frame(&mut io).await? {
        let mut frame = Some(frame);
        loop {
            {
                let mut inner = shared.lock();
                if frame
                    .as_ref()
                    .is_some_and(|frame| frame.kind != Kind::Reset)
                    || inner.controls.len() < CONTROL_QUEUE
                {
                    inner.receive(frame.take().expect("unprocessed relay frame"))?;
                    shared.output.notify_one();
                    break;
                }
            }
            shared.control_space.notified().await;
        }
        tokio::task::consume_budget().await;
    }
    Ok(())
}

async fn drive_writer(mut io: impl AsyncWrite + Unpin, shared: &Shared) -> io::Result<()> {
    loop {
        let next = shared.lock().next(shared)?;
        let Some(next) = next else {
            shared.output.notified().await;
            continue;
        };
        write_frame(&mut io, &next).await?;
        if let Some(pipe) = shared.lock().flushing.take() {
            let mut pipe = pipe.lock().expect("relay pipe lock");
            pipe.in_flight = false;
            pipe.finish_written |= next.kind == Kind::Finish;
            wake(&mut pipe.writer);
        }
        tokio::task::consume_budget().await;
    }
}

fn wake(waker: &mut Option<Waker>) {
    if let Some(waker) = waker.take() {
        waker.wake();
    }
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "relay connection closed")
}

fn reset() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionReset, "relay stream reset")
}
