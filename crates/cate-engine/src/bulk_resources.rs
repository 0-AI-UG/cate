use crate::{LocalClient, RuntimeEndpoint};
use cate_foundation::{fill_random, open_unlinked_file};
use cate_protocol::{
    BULK_CHUNK_BYTES, BulkDescriptor, BulkHandle, BulkTicket, browser_data_rpc::MAX_DOWNLOAD_BYTES,
    file_rpc::MAX_FILE_PDF_CAPTURE_BYTES,
};
use cate_transport::{BulkChannel, BulkTransferLimits};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::File,
    future::{Future, pending},
    io::{self, BufRead},
    os::unix::fs::FileExt,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::Instant,
};

mod tunnels;
pub(crate) use tunnels::TunnelClaim;

const MAX_CAPTURES: u32 = 4;
const MAX_PAYLOAD: usize = 20 * 1024 * 1024;
const MAX_SESSION_BYTES: usize = 24 * 1024 * 1024;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_RESOURCES: usize = 128;
const MAX_PER_SESSION: usize = 2;
const MAX_SESSIONS: usize = 64;
const MAX_WORKSPACE_TUNNELS: usize = 32;
/// As many connections as one page host holds open. Pages load their parts side
/// by side, and a denied connection is a failed load.
const MAX_SESSION_TUNNELS: usize = 16;
const LIFETIME: Duration = Duration::from_secs(60);
/// A browser download of the largest size takes longer than other payloads,
/// over the relay above all. A transfer that stalls ends long before.
const DOWNLOAD_LIFETIME: Duration = Duration::from_secs(60 * 60);

pub trait BulkTicketSource: Send + Sync + 'static {
    fn fresh(&self) -> io::Result<[u8; 16]>;
}
struct OsTickets;
impl BulkTicketSource for OsTickets {
    fn fresh(&self) -> io::Result<[u8; 16]> {
        let mut bytes = [0; 16];
        fill_random(&mut bytes)?;
        Ok(bytes)
    }
}
#[derive(Debug)]
pub enum BulkResourceError {
    Unavailable,
    Unauthorized,
    Capacity,
    TooLarge,
    Busy,
    Closed,
    IdExhausted,
    Poisoned,
    Entropy(io::Error),
    Encoding(serde_json::Error),
    WorkerFailed,
}
impl fmt::Display for BulkResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "bulk resource unavailable",
            Self::Unauthorized => "bulk resource belongs to another admission",
            Self::Capacity => "bulk resource capacity reached",
            Self::TooLarge => "bulk payload too large",
            Self::Busy => "bulk resource busy or not ready",
            Self::Closed => "bulk resource session closed",
            Self::IdExhausted => "bulk resource IDs exhausted",
            Self::Poisoned => "bulk resource state poisoned",
            Self::Entropy(_) => "bulk ticket entropy unavailable",
            Self::Encoding(_) => "bulk payload serialization failed",
            Self::WorkerFailed => "bulk capture worker failed",
        })
    }
}
impl Error for BulkResourceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Entropy(error) => Some(error),
            Self::Encoding(error) => Some(error),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkResourceUsage {
    pub sessions: usize,
    pub resources: usize,
    pub bytes: usize,
}

struct OwnerLease(Arc<RuntimeEndpoint>);
impl Drop for OwnerLease {
    fn drop(&mut self) {
        self.0.bulk_owned.store(false, Ordering::Release);
    }
}
pub(crate) struct Arrival(Arc<Mutex<Budget>>);
impl Drop for Arrival {
    fn drop(&mut self) {
        if let Ok(mut budget) = self.0.lock() {
            budget.arriving -= 1;
        }
    }
}
struct Budget {
    usage: BulkResourceUsage,
    membership_revision: u64,
    /// Connections accepted and not yet a session or turned away.
    arriving: usize,
    per_session: BTreeMap<u64, SessionUsage>,
    activity: watch::Sender<usize>,
    _lease: OwnerLease,
}
#[derive(Clone, Copy, Default)]
struct SessionUsage {
    resources: usize,
    ordinary_bytes: usize,
    pdf_capture: bool,
}

#[derive(Clone, Copy)]
enum ResourceKind {
    Ordinary,
    PdfCapture,
    /// A browser download, always on disk. It does not count against the
    /// bytes of the others; each session holds at most its two resources.
    Download,
}

struct Reservation {
    budget: Arc<Mutex<Budget>>,
    session: u64,
    bytes: usize,
    kind: ResourceKind,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Ok(mut budget) = self.budget.lock() {
            budget.usage.resources -= 1;
            budget.usage.bytes -= self.bytes;
            if let Some(usage) = budget.per_session.get_mut(&self.session) {
                usage.resources -= 1;
                match self.kind {
                    ResourceKind::Ordinary => usage.ordinary_bytes -= self.bytes,
                    ResourceKind::PdfCapture => usage.pdf_capture = false,
                    ResourceKind::Download => {}
                }
                if usage.resources == 0 {
                    budget.per_session.remove(&self.session);
                }
            }
        }
    }
}
enum Payload {
    Download(Arc<[u8]>),
    FileDownload(File),
    Upload {
        backing: UploadBacking,
        completed: Mutex<Option<CompletedUpload>>,
    },
}

#[derive(Clone, Copy)]
enum UploadBacking {
    Memory,
    Disk,
}

#[derive(Clone)]
enum CompletedUpload {
    Memory(Arc<Vec<u8>>),
    Disk(Arc<File>),
}
fn reserve(
    session: &Arc<Session>,
    length: usize,
    kind: ResourceKind,
) -> Result<Reservation, BulkResourceError> {
    let reservation = {
        let mut budget = session
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        let mut usage = budget
            .per_session
            .get(&session.id)
            .copied()
            .unwrap_or_default();
        let session_full = match kind {
            ResourceKind::Ordinary => usage.ordinary_bytes + length > MAX_SESSION_BYTES,
            ResourceKind::PdfCapture => usage.pdf_capture,
            ResourceKind::Download => false,
        };
        let length = match kind {
            ResourceKind::Download => 0,
            _ => length,
        };
        if budget.usage.resources >= MAX_RESOURCES
            || budget.usage.bytes + length > MAX_BYTES
            || usage.resources >= MAX_PER_SESSION
            || session_full
        {
            return Err(BulkResourceError::Capacity);
        }
        budget.usage.resources += 1;
        budget.usage.bytes += length;
        usage.resources += 1;
        match kind {
            ResourceKind::Ordinary => usage.ordinary_bytes += length,
            ResourceKind::PdfCapture => usage.pdf_capture = true,
            ResourceKind::Download => {}
        }
        budget.per_session.insert(session.id, usage);
        Reservation {
            budget: session.inner.budget.clone(),
            session: session.id,
            bytes: length,
            kind,
        }
    };
    Ok(reservation)
}
struct Entry {
    descriptor: BulkDescriptor,
    session: Weak<Session>,
    data: Payload,
    expires: Instant,
    stopped: watch::Sender<bool>,
    reading: AtomicBool,
    _reservation: Reservation,
}
struct State {
    shut_down: bool,
    next_id: u64,
    tickets: BTreeMap<BulkTicket, Arc<Entry>>,
    tunnels: BTreeMap<cate_protocol::tunnel_rpc::TunnelTicket, tunnels::PendingTunnel>,
}
struct Inner {
    state: Mutex<State>,
    budget: Arc<Mutex<Budget>>,
    endpoint: Arc<RuntimeEndpoint>,
    entropy: Arc<dyn BulkTicketSource>,
    captures: Arc<Semaphore>,
    accepting: AtomicBool,
    tunnel_slots: Arc<Semaphore>,
}
#[derive(Clone)]
pub struct BulkResources {
    inner: Arc<Inner>,
}
/// Where connections come into a workspace. It does not keep the workspace, so
/// whoever waits for its end can hold one.
#[derive(Clone)]
pub(crate) struct Door(Weak<Inner>);
impl Door {
    /// As `BulkResources::arrival`.
    pub(crate) fn arrival(&self) -> Option<Arrival> {
        let inner = self.0.upgrade()?;
        BulkResources { inner }.arrival()
    }
}
struct Session {
    id: u64,
    owner: SessionOwner,
    open: AtomicBool,
    stopped: watch::Sender<bool>,
    inner: Arc<Inner>,
    tunnel_slots: Arc<Semaphore>,
}

enum SessionOwner {
    LocalDevice(String),
    DirectConnection,
}

enum ResourceClaim<'a> {
    Local(&'a LocalClient),
    Direct(u64),
}

pub(crate) enum BulkTransfer {
    Download(BulkRead),
    Upload(BulkUpload),
}

/// Sole session owner, held by a control connection's service. Dropping it
/// revokes every ticket even if publishers or active reads still exist.
pub struct BulkSession {
    session: Arc<Session>,
}
#[derive(Clone)]
pub struct BulkPublisher {
    session: Weak<Session>,
}
/// Reserve before obtaining a snapshot, so retained capture inputs are bounded.
/// The permit and runtime lease follow actual blocking work after caller cancel.
pub struct BulkCapture {
    session: Arc<Session>,
    _permit: OwnedSemaphorePermit,
}
/// A cached reply owns this publication. Dropping it revokes the ticket.
/// Active readers retain their allocation charge until they finish.
pub struct BulkPublication {
    handle: BulkHandle,
    publisher: BulkPublisher,
}
impl BulkPublication {
    pub fn handle(&self) -> &BulkHandle {
        &self.handle
    }
}
impl Drop for BulkPublication {
    fn drop(&mut self) {
        let _ = self.publisher.release(&self.handle);
    }
}
struct CaptureBuffer {
    bytes: Vec<u8>,
    exceeded: bool,
}
impl io::Write for CaptureBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PAYLOAD - self.bytes.len() {
            self.exceeded = true;
            return Err(io::Error::other("bulk capture exceeds payload limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl BulkCapture {
    /// Bounded native work which returns no bulk publication. A dropped waiter
    /// retains actual worker/session ownership through completion.
    pub(crate) async fn work<T: Send + 'static>(
        self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, BulkResourceError> {
        tokio::task::spawn_blocking(move || {
            let capture = self;
            let work = work;
            if !capture.session.open.load(Ordering::Acquire)
                || !capture.session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
            Ok(work())
        })
        .await
        .map_err(|_| BulkResourceError::WorkerFailed)?
    }

    /// Retain the bounded capture permit and endpoint lease through actual
    /// native work, even if the RPC future is canceled. Domain failures publish
    /// no resource and remain distinct from registry/worker failures.
    pub(crate) async fn publish_bytes<E: Send + 'static>(
        self,
        work: impl FnOnce() -> Result<Vec<u8>, E> + Send + 'static,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        tokio::task::spawn_blocking(move || self.publish_bytes_on_worker(work))
            .await
            .map_err(|_| BulkResourceError::WorkerFailed)?
    }

    /// Publish on an existing bounded native worker which owns this capture.
    pub(crate) fn publish_bytes_on_worker<E>(
        self,
        work: impl FnOnce() -> Result<Vec<u8>, E>,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        if !self.session.open.load(Ordering::Acquire)
            || !self.session.inner.accepting.load(Ordering::Acquire)
        {
            return Err(BulkResourceError::Closed);
        }
        let bytes = match work() {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Err(error)),
        };
        let publisher = BulkPublisher {
            session: Arc::downgrade(&self.session),
        };
        let handle = publisher.publish(bytes)?;
        Ok(Ok(BulkPublication { handle, publisher }))
    }

    /// The native owner provides a private, immutable file with a verified
    /// descriptor. The capture lease covers creation and publication.
    pub(crate) async fn publish_file<E: Send + 'static>(
        self,
        work: impl FnOnce() -> Result<(File, u64, [u8; 32]), E> + Send + 'static,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        self.publish_file_of_kind(ResourceKind::Ordinary, work)
            .await
    }

    /// A stored browser download, far larger than other files.
    pub(crate) async fn publish_download_file<E: Send + 'static>(
        self,
        work: impl FnOnce() -> Result<(File, u64, [u8; 32]), E> + Send + 'static,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        self.publish_file_of_kind(ResourceKind::Download, work)
            .await
    }

    /// One PDF file may use the larger disk-backed quota on each session.
    /// Its full length still counts against the runtime's shared bulk budget.
    pub(crate) async fn publish_pdf_file<E: Send + 'static>(
        self,
        work: impl FnOnce() -> Result<(File, u64, [u8; 32]), E> + Send + 'static,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        self.publish_file_of_kind(ResourceKind::PdfCapture, work)
            .await
    }

    async fn publish_file_of_kind<E: Send + 'static>(
        self,
        kind: ResourceKind,
        work: impl FnOnce() -> Result<(File, u64, [u8; 32]), E> + Send + 'static,
    ) -> Result<Result<BulkPublication, E>, BulkResourceError> {
        let publisher = BulkPublisher {
            session: Arc::downgrade(&self.session),
        };
        self.work(move || {
            let (file, length, digest) = match work() {
                Ok(resource) => resource,
                Err(error) => return Ok(Err(error)),
            };
            let handle = publisher.publish_file(file, length, digest, kind)?;
            Ok(Ok(BulkPublication { handle, publisher }))
        })
        .await?
    }

    pub(crate) async fn reserve_upload(
        self,
        length: u64,
        sha256: [u8; 32],
    ) -> Result<BulkPublication, BulkResourceError> {
        self.reserve_upload_backed(length, sha256, UploadBacking::Memory)
            .await
    }

    pub(crate) async fn reserve_file_upload(
        self,
        length: u64,
        sha256: [u8; 32],
    ) -> Result<BulkPublication, BulkResourceError> {
        self.reserve_upload_backed(length, sha256, UploadBacking::Disk)
            .await
    }

    async fn reserve_upload_backed(
        self,
        length: u64,
        sha256: [u8; 32],
        backing: UploadBacking,
    ) -> Result<BulkPublication, BulkResourceError> {
        let publisher = BulkPublisher {
            session: Arc::downgrade(&self.session),
        };
        self.work(move || {
            let handle = publisher.reserve_upload_with_backing(length, sha256, backing)?;
            Ok(BulkPublication { handle, publisher })
        })
        .await?
    }

    pub(crate) async fn process_uploaded_file<T: Send + 'static>(
        self,
        uploaded: BulkUploadedFile,
        work: impl FnOnce(&File) -> T + Send + 'static,
    ) -> Result<T, BulkResourceError> {
        if !uploaded
            ._entry
            .session
            .upgrade()
            .is_some_and(|owner| Arc::ptr_eq(&owner, &self.session))
        {
            return Err(BulkResourceError::Unauthorized);
        }
        self.work(move || {
            let uploaded = uploaded;
            work(&uploaded.file)
        })
        .await
    }

    /// The permit and input lease remain with actual work after caller cancel.
    pub(crate) async fn process_uploaded<T: Send + 'static>(
        self,
        uploaded: BulkUploaded,
        work: impl FnOnce(&[u8]) -> T + Send + 'static,
    ) -> Result<T, BulkResourceError> {
        if !uploaded
            ._entry
            .session
            .upgrade()
            .is_some_and(|owner| Arc::ptr_eq(&owner, &self.session))
        {
            return Err(BulkResourceError::Unauthorized);
        }
        tokio::task::spawn_blocking(move || {
            let capture = self;
            let uploaded = uploaded;
            if !capture.session.open.load(Ordering::Acquire)
                || !capture.session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
            Ok(work(uploaded.bytes()))
        })
        .await
        .map_err(|_| BulkResourceError::WorkerFailed)?
    }

    pub async fn publish_json<T: Serialize + Send + 'static>(
        self,
        value: T,
    ) -> Result<BulkPublication, BulkResourceError> {
        tokio::task::spawn_blocking(move || {
            let capture = self;
            // Drop captured input before the permit, including error unwinds.
            let value = value;
            if !capture.session.open.load(Ordering::Acquire)
                || !capture.session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
            let mut buffer = CaptureBuffer {
                bytes: Vec::with_capacity(MAX_PAYLOAD),
                exceeded: false,
            };
            if let Err(error) = serde_json::to_writer(&mut buffer, &value) {
                return Err(if buffer.exceeded {
                    BulkResourceError::TooLarge
                } else {
                    BulkResourceError::Encoding(error)
                });
            }
            let publisher = BulkPublisher {
                session: Arc::downgrade(&capture.session),
            };
            let handle = publisher.publish(buffer.bytes)?;
            Ok(BulkPublication { handle, publisher })
        })
        .await
        .map_err(|_| BulkResourceError::WorkerFailed)?
    }
}
/// One pending upload receiver. The reservation follows this lease until the
/// actual transfer ends, including release/expiry/control-close cancellation.
pub struct BulkUpload {
    entry: Arc<Entry>,
    ticket: BulkTicket,
}
impl Drop for BulkUpload {
    fn drop(&mut self) {
        self.entry.reading.store(false, Ordering::Release);
    }
}
/// Borrowed completed bytes. Holding this guard retains their quota charge.
pub struct BulkUploaded {
    // Drop the borrowed allocation reference before its accounting lease.
    bytes: Arc<Vec<u8>>,
    _entry: Arc<Entry>,
}
impl BulkUploaded {
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }
}
pub(crate) struct BulkUploadedFile {
    file: Arc<File>,
    _entry: Arc<Entry>,
}

struct UploadBuffer {
    // Free staging before allowing another writer or releasing its quota.
    bytes: Vec<u8>,
    _receiver: BulkUpload,
}
impl AsyncWrite for UploadBuffer {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().bytes).poll_write(cx, bytes)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().bytes).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().bytes).poll_shutdown(cx)
    }
}
pub struct BulkRead {
    entry: Arc<Entry>,
}
impl Drop for BulkRead {
    fn drop(&mut self) {
        self.entry.reading.store(false, Ordering::Release);
    }
}

fn next_id(state: &mut State) -> Result<u64, BulkResourceError> {
    state.next_id = state
        .next_id
        .checked_add(1)
        .ok_or(BulkResourceError::IdExhausted)?;
    Ok(state.next_id)
}
fn expire(state: &mut State, now: Instant) {
    state.tunnels.retain(|_, grant| grant.expires > now);
    state.tickets.retain(|_, entry| {
        if entry.expires <= now {
            entry.stopped.send_replace(true);
            false
        } else {
            true
        }
    });
}
impl RuntimeEndpoint {
    pub fn open_bulk_resources(self: Arc<Self>) -> io::Result<BulkResources> {
        self.open_bulk_resources_with_tickets(Arc::new(OsTickets))
    }
    pub fn open_bulk_resources_with_tickets(
        self: Arc<Self>,
        entropy: Arc<dyn BulkTicketSource>,
    ) -> io::Result<BulkResources> {
        self.bulk_owned
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "bulk resource owner already active",
                )
            })?;
        let budget = Arc::new(Mutex::new(Budget {
            usage: BulkResourceUsage {
                sessions: 0,
                resources: 0,
                bytes: 0,
            },
            per_session: BTreeMap::new(),
            membership_revision: 0,
            arriving: 0,
            activity: watch::channel(0).0,
            _lease: OwnerLease(self.clone()),
        }));
        Ok(BulkResources {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    shut_down: false,
                    next_id: 0,
                    tickets: BTreeMap::new(),
                    tunnels: BTreeMap::new(),
                }),
                budget,
                endpoint: self,
                entropy,
                captures: Arc::new(Semaphore::new(MAX_CAPTURES as usize)),
                accepting: AtomicBool::new(true),
                tunnel_slots: Arc::new(Semaphore::new(MAX_WORKSPACE_TUNNELS)),
            }),
        })
    }
}
impl BulkResources {
    pub(crate) fn belongs_to(&self, endpoint: &Arc<RuntimeEndpoint>) -> bool {
        Arc::ptr_eq(&self.inner.endpoint, endpoint)
    }
    pub(crate) fn close_if_membership(
        &self,
        expected: usize,
        revision: Option<u64>,
    ) -> Result<bool, BulkResourceError> {
        let _state = self
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        let budget = self
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if !self.inner.accepting.load(Ordering::Acquire)
            || budget.usage.sessions != expected
            || (expected == 0 && budget.arriving != 0)
            || revision.is_some_and(|revision| {
                revision != budget.membership_revision || revision == u64::MAX
            })
        {
            return Ok(false);
        }
        self.inner.accepting.store(false, Ordering::Release);
        Ok(true)
    }
    /// Holds off an idle stop while a connection is being admitted: a client
    /// that got the runtime's hello then finds it running. `None` once the
    /// runtime refuses new work.
    pub(crate) fn arrival(&self) -> Option<Arrival> {
        let _state = self.inner.state.lock().ok()?;
        if !self.inner.accepting.load(Ordering::Acquire) {
            return None;
        }
        self.inner.budget.lock().ok()?.arriving += 1;
        Some(Arrival(self.inner.budget.clone()))
    }
    pub(crate) fn door(&self) -> Door {
        Door(Arc::downgrade(&self.inner))
    }
    pub(crate) fn membership(&self) -> Result<(u32, u64), BulkResourceError> {
        let budget = self
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        Ok((
            budget
                .usage
                .sessions
                .try_into()
                .expect("bounded session count"),
            budget.membership_revision,
        ))
    }
    pub(crate) fn resume_failed_stop(&self) {
        if let Ok(state) = self.inner.state.lock()
            && !state.shut_down
        {
            self.inner.accepting.store(true, Ordering::Release);
        }
    }

    pub(crate) fn session_activity(&self) -> Result<watch::Receiver<usize>, BulkResourceError> {
        Ok(self
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?
            .activity
            .subscribe())
    }
    pub fn session(&self, client: &LocalClient) -> Result<BulkSession, BulkResourceError> {
        self.open_session(client, SessionOwner::LocalDevice(client.device_id().into()))
    }

    pub(crate) fn direct_session(
        &self,
        client: &LocalClient,
    ) -> Result<BulkSession, BulkResourceError> {
        self.open_session(client, SessionOwner::DirectConnection)
    }

    fn open_session(
        &self,
        client: &LocalClient,
        owner: SessionOwner,
    ) -> Result<BulkSession, BulkResourceError> {
        if !client.belongs_to(&self.inner.endpoint) {
            return Err(BulkResourceError::Unauthorized);
        }
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(BulkResourceError::Closed);
        }
        expire(&mut state, Instant::now());
        let mut budget = self
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if budget.usage.sessions >= MAX_SESSIONS {
            return Err(BulkResourceError::Capacity);
        }
        let id = next_id(&mut state)?;
        budget.usage.sessions += 1;
        budget.membership_revision = budget.membership_revision.saturating_add(1);
        budget.activity.send_replace(budget.usage.sessions);
        let (stopped, _) = watch::channel(false);
        Ok(BulkSession {
            session: Arc::new(Session {
                id,
                owner,
                open: AtomicBool::new(true),
                stopped,
                inner: self.inner.clone(),
                tunnel_slots: Arc::new(Semaphore::new(MAX_SESSION_TUNNELS)),
            }),
        })
    }
    /// Freeze new work, revoke tickets, then drain actual bounded capture jobs.
    /// The composition must stop/join its stream transfers before this call.
    pub async fn shutdown(&self) -> Result<(), BulkResourceError> {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?;
            state.shut_down = true;
            self.inner.accepting.store(false, Ordering::Release);
            for entry in state.tickets.values() {
                entry.stopped.send_replace(true);
            }
            state.tickets.clear();
            state.tunnels.clear();
        }
        let _idle = self
            .inner
            .captures
            .clone()
            .acquire_many_owned(MAX_CAPTURES)
            .await
            .map_err(|_| BulkResourceError::Closed)?;
        Ok(())
    }
    pub fn usage(&self) -> Result<BulkResourceUsage, BulkResourceError> {
        Ok(self
            .inner
            .budget
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?
            .usage)
    }
    /// Composition drives expiry; claims/publications also sweep expired tickets.
    pub fn expire(&self, now: Instant) -> Result<(), BulkResourceError> {
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        expire(&mut state, now);
        Ok(())
    }
    fn claim_entry(
        &self,
        claim: ResourceClaim<'_>,
        handle: &BulkHandle,
    ) -> Result<Arc<Entry>, BulkResourceError> {
        if matches!(&claim, ResourceClaim::Local(client) if !client.belongs_to(&self.inner.endpoint))
        {
            return Err(BulkResourceError::Unauthorized);
        }
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(BulkResourceError::Unavailable);
        }
        expire(&mut state, Instant::now());
        let entry = state
            .tickets
            .get(&handle.ticket)
            .ok_or(BulkResourceError::Unavailable)?;
        let session = entry
            .session
            .upgrade()
            .ok_or(BulkResourceError::Unavailable)?;
        if !session.open.load(Ordering::Acquire) || !session.inner.accepting.load(Ordering::Acquire)
        {
            return Err(BulkResourceError::Unavailable);
        }
        if !session.matches(claim) {
            return Err(BulkResourceError::Unauthorized);
        }
        if entry.descriptor != handle.descriptor {
            return Err(BulkResourceError::Unavailable);
        }
        Ok(entry.clone())
    }
    fn acquire(entry: &Arc<Entry>) -> Result<(), BulkResourceError> {
        entry
            .reading
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| BulkResourceError::Busy)
    }
    pub fn claim(
        &self,
        client: &LocalClient,
        handle: &BulkHandle,
    ) -> Result<BulkRead, BulkResourceError> {
        Self::claim_download(self.claim_entry(ResourceClaim::Local(client), handle)?)
    }

    fn claim_download(entry: Arc<Entry>) -> Result<BulkRead, BulkResourceError> {
        if !matches!(&entry.data, Payload::Download(_) | Payload::FileDownload(_)) {
            return Err(BulkResourceError::Unavailable);
        }
        Self::acquire(&entry)?;
        Ok(BulkRead { entry })
    }
    pub fn claim_upload(
        &self,
        client: &LocalClient,
        handle: &BulkHandle,
    ) -> Result<BulkUpload, BulkResourceError> {
        Self::claim_staging(
            self.claim_entry(ResourceClaim::Local(client), handle)?,
            handle,
        )
    }

    pub(crate) fn claim_direct(
        &self,
        session: u64,
        handle: &BulkHandle,
    ) -> Result<BulkTransfer, BulkResourceError> {
        let entry = self.claim_entry(ResourceClaim::Direct(session), handle)?;
        match &entry.data {
            Payload::Download(_) | Payload::FileDownload(_) => {
                Self::claim_download(entry).map(BulkTransfer::Download)
            }
            Payload::Upload { .. } => Self::claim_staging(entry, handle).map(BulkTransfer::Upload),
        }
    }

    fn claim_staging(
        entry: Arc<Entry>,
        handle: &BulkHandle,
    ) -> Result<BulkUpload, BulkResourceError> {
        if !matches!(&entry.data, Payload::Upload { .. }) {
            return Err(BulkResourceError::Unavailable);
        }
        Self::acquire(&entry)?;
        let upload = BulkUpload {
            entry,
            ticket: handle.ticket.clone(),
        };
        if let Payload::Upload { completed, .. } = &upload.entry.data
            && completed
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?
                .is_some()
        {
            return Err(BulkResourceError::Busy);
        }
        Ok(upload)
    }
}
impl BulkSession {
    pub(crate) fn id(&self) -> u64 {
        self.session.id
    }

    pub fn publisher(&self) -> BulkPublisher {
        BulkPublisher {
            session: Arc::downgrade(&self.session),
        }
    }
}
impl Session {
    fn matches(&self, claim: ResourceClaim<'_>) -> bool {
        match (&self.owner, claim) {
            (SessionOwner::LocalDevice(device), ResourceClaim::Local(client)) => {
                device == client.device_id()
            }
            (SessionOwner::DirectConnection, ResourceClaim::Direct(id)) => id == self.id,
            _ => false,
        }
    }
}
impl Drop for BulkSession {
    fn drop(&mut self) {
        self.session.open.store(false, Ordering::Release);
        self.session.stopped.send_replace(true);
        if let Ok(mut state) = self.session.inner.state.lock() {
            let owner = Arc::downgrade(&self.session);
            state.tunnels.retain(|_, grant| !grant.owner.ptr_eq(&owner));
            state.tickets.retain(|_, entry| {
                let owned = entry
                    .session
                    .upgrade()
                    .is_some_and(|session| session.id == self.session.id);
                if owned {
                    entry.stopped.send_replace(true);
                }
                !owned
            });
        }
        if let Ok(mut budget) = self.session.inner.budget.lock() {
            budget.usage.sessions -= 1;
            budget.membership_revision = budget.membership_revision.saturating_add(1);
            budget.activity.send_replace(budget.usage.sessions);
        }
    }
}
impl BulkPublisher {
    pub(crate) fn publish_owned(
        &self,
        bytes: Vec<u8>,
    ) -> Result<BulkPublication, BulkResourceError> {
        let handle = self.publish(bytes)?;
        Ok(BulkPublication {
            handle,
            publisher: self.clone(),
        })
    }
    /// Fail immediately at capacity; never queue snapshot inputs without a bound.
    pub fn capture(&self) -> Result<BulkCapture, BulkResourceError> {
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        if !session.open.load(Ordering::Acquire) || !session.inner.accepting.load(Ordering::Acquire)
        {
            return Err(BulkResourceError::Closed);
        }
        let permit = session
            .inner
            .captures
            .clone()
            .try_acquire_owned()
            .map_err(|_| BulkResourceError::Capacity)?;
        if !session.inner.accepting.load(Ordering::Acquire) {
            return Err(BulkResourceError::Closed);
        }
        Ok(BulkCapture {
            session,
            _permit: permit,
        })
    }
    /// Memory-backed immutable capture. Hashing/entropy are synchronous; large
    /// serialization/capture jobs belong off the interaction executor.
    pub fn publish(&self, bytes: Vec<u8>) -> Result<BulkHandle, BulkResourceError> {
        if bytes.len() > MAX_PAYLOAD {
            return Err(BulkResourceError::TooLarge);
        }
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        if !session.open.load(Ordering::Acquire) || !session.inner.accepting.load(Ordering::Acquire)
        {
            return Err(BulkResourceError::Closed);
        }
        {
            let mut state = session
                .inner
                .state
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?;
            expire(&mut state, Instant::now());
        }
        let reservation = reserve(&session, bytes.len(), ResourceKind::Ordinary)?;
        let digest = Sha256::digest(&bytes).into();
        let data: Arc<[u8]> = bytes.into();
        Self::insert(
            &session,
            data.len() as u64,
            digest,
            Payload::Download(data),
            reservation,
        )
    }
    fn publish_file(
        &self,
        file: File,
        length: u64,
        digest: [u8; 32],
        kind: ResourceKind,
    ) -> Result<BulkHandle, BulkResourceError> {
        let limit = match kind {
            ResourceKind::Ordinary => MAX_PAYLOAD as u64,
            ResourceKind::PdfCapture => u64::from(MAX_FILE_PDF_CAPTURE_BYTES),
            ResourceKind::Download => MAX_DOWNLOAD_BYTES,
        };
        if length > limit {
            return Err(BulkResourceError::TooLarge);
        }
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        {
            let mut state = session
                .inner
                .state
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?;
            expire(&mut state, Instant::now());
            if !session.open.load(Ordering::Acquire)
                || !session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
        }
        let reservation = reserve(&session, length as usize, kind)?;
        Self::insert(
            &session,
            length,
            digest,
            Payload::FileDownload(file),
            reservation,
        )
    }

    /// Reserve declared bytes before creating any incoming staging buffer.
    pub fn reserve_upload(
        &self,
        length: u64,
        sha256: [u8; 32],
    ) -> Result<BulkHandle, BulkResourceError> {
        self.reserve_upload_with_backing(length, sha256, UploadBacking::Memory)
    }

    fn reserve_upload_with_backing(
        &self,
        length: u64,
        sha256: [u8; 32],
        backing: UploadBacking,
    ) -> Result<BulkHandle, BulkResourceError> {
        // Only browser downloads are received on disk.
        let (kind, limit) = match backing {
            UploadBacking::Memory => (ResourceKind::Ordinary, MAX_PAYLOAD as u64),
            UploadBacking::Disk => (ResourceKind::Download, MAX_DOWNLOAD_BYTES),
        };
        if length > limit {
            return Err(BulkResourceError::TooLarge);
        }
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        {
            let mut state = session
                .inner
                .state
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?;
            expire(&mut state, Instant::now());
            if !session.open.load(Ordering::Acquire)
                || !session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
        }
        let reservation = reserve(&session, length as usize, kind)?;
        Self::insert(
            &session,
            length,
            sha256,
            Payload::Upload {
                backing,
                completed: Mutex::new(None),
            },
            reservation,
        )
    }
    fn insert(
        session: &Arc<Session>,
        length: u64,
        digest: [u8; 32],
        payload: Payload,
        reservation: Reservation,
    ) -> Result<BulkHandle, BulkResourceError> {
        for _ in 0..4 {
            // Entropy is a native port: never call it while holding registry
            // state, so session close and other publishers can still progress.
            let ticket = BulkTicket::from_bytes(
                session
                    .inner
                    .entropy
                    .fresh()
                    .map_err(BulkResourceError::Entropy)?,
            );
            let mut state = session
                .inner
                .state
                .lock()
                .map_err(|_| BulkResourceError::Poisoned)?;
            expire(&mut state, Instant::now());
            if !session.open.load(Ordering::Acquire)
                || !session.inner.accepting.load(Ordering::Acquire)
            {
                return Err(BulkResourceError::Closed);
            }
            if state.tickets.contains_key(&ticket) {
                continue;
            }
            let lifetime = match reservation.kind {
                ResourceKind::Download => DOWNLOAD_LIFETIME,
                _ => LIFETIME,
            };
            let descriptor = BulkDescriptor {
                id: next_id(&mut state)?,
                length,
                sha256: digest,
            };
            let (stopped, _) = watch::channel(false);
            let entry = Arc::new(Entry {
                descriptor: descriptor.clone(),
                session: Arc::downgrade(session),
                data: payload,
                expires: Instant::now() + lifetime,
                stopped,
                reading: AtomicBool::new(false),
                _reservation: reservation,
            });
            state.tickets.insert(ticket.clone(), entry);
            return Ok(BulkHandle { ticket, descriptor });
        }
        Err(BulkResourceError::Capacity)
    }

    /// Only this control owner can obtain completed bytes; the guard keeps the
    /// reservation alive if the ticket is subsequently revoked.
    pub fn uploaded(&self, handle: &BulkHandle) -> Result<BulkUploaded, BulkResourceError> {
        let entry = self.uploaded_entry(handle)?;
        let CompletedUpload::Memory(bytes) = completed_upload(&entry)? else {
            return Err(BulkResourceError::Unavailable);
        };
        Ok(BulkUploaded {
            bytes,
            _entry: entry,
        })
    }

    pub(crate) fn uploaded_file(
        &self,
        handle: &BulkHandle,
    ) -> Result<BulkUploadedFile, BulkResourceError> {
        let entry = self.uploaded_entry(handle)?;
        let CompletedUpload::Disk(file) = completed_upload(&entry)? else {
            return Err(BulkResourceError::Unavailable);
        };
        Ok(BulkUploadedFile {
            file,
            _entry: entry,
        })
    }

    fn uploaded_entry(&self, handle: &BulkHandle) -> Result<Arc<Entry>, BulkResourceError> {
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        let mut state = session
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        expire(&mut state, Instant::now());
        if !session.open.load(Ordering::Acquire) || !session.inner.accepting.load(Ordering::Acquire)
        {
            return Err(BulkResourceError::Closed);
        }
        let entry = state
            .tickets
            .get(&handle.ticket)
            .ok_or(BulkResourceError::Unavailable)?;
        if entry.descriptor != handle.descriptor
            || !entry
                .session
                .upgrade()
                .is_some_and(|owner| owner.id == session.id)
        {
            return Err(BulkResourceError::Unauthorized);
        }
        Ok(entry.clone())
    }

    pub(crate) fn available(&self, handle: &BulkHandle) -> bool {
        let Some(session) = self.session.upgrade() else {
            return false;
        };
        session.open.load(Ordering::Acquire)
            && session.inner.state.lock().is_ok_and(|state| {
                state.tickets.get(&handle.ticket).is_some_and(|entry| {
                    entry.descriptor == handle.descriptor
                        && entry.expires > Instant::now()
                        && entry
                            .session
                            .upgrade()
                            .is_some_and(|owner| owner.id == session.id)
                })
            })
    }

    pub fn release(&self, handle: &BulkHandle) -> Result<bool, BulkResourceError> {
        let session = self.session.upgrade().ok_or(BulkResourceError::Closed)?;
        let mut state = session
            .inner
            .state
            .lock()
            .map_err(|_| BulkResourceError::Poisoned)?;
        let matching = state.tickets.get(&handle.ticket).is_some_and(|entry| {
            entry.descriptor == handle.descriptor
                && entry
                    .session
                    .upgrade()
                    .is_some_and(|owner| owner.id == session.id)
        });
        if matching && let Some(entry) = state.tickets.remove(&handle.ticket) {
            entry.stopped.send_replace(true);
        }
        Ok(matching)
    }
}
impl BulkRead {
    pub fn descriptor(&self) -> &BulkDescriptor {
        &self.entry.descriptor
    }
    pub async fn send<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        self,
        channel: BulkChannel<R, W>,
        limits: BulkTransferLimits,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<u64> {
        let descriptor = self.entry.descriptor.clone();
        let mut stopped = self.entry.stopped.subscribe();
        let session = self.entry.session.upgrade().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Interrupted, "bulk resource session closed")
        })?;
        let workers = session.inner.captures.clone();
        let mut session_stopped = session.stopped.subscribe();
        drop(session);
        let expiry = self.entry.expires;
        let interrupted = async move {
            tokio::select! {
                () = cancel => {},
                _ = stopped.wait_for(|value| *value) => {},
                _ = session_stopped.wait_for(|value| *value) => {},
                _ = tokio::time::sleep_until(expiry) => {},
            }
        };
        match &self.entry.data {
            Payload::Download(data) => {
                let source = io::Cursor::new(data.clone());
                let _lease = self;
                channel.send(source, descriptor, limits, interrupted).await
            }
            Payload::FileDownload(_) => {
                channel
                    .send(
                        FileRead::new(self, workers),
                        descriptor,
                        limits,
                        interrupted,
                    )
                    .await
            }
            Payload::Upload { .. } => Err(io::Error::other("resource is not a download")),
        }
    }
}

type ReadJob = Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send>>;

/// Positional reads start at zero for each claim. A cancelled stream leaves its
/// native read holding the claim and quota until the worker really stops.
struct FileRead {
    lease: Arc<BulkRead>,
    workers: Arc<Semaphore>,
    offset: u64,
    bytes: io::Cursor<Vec<u8>>,
    job: Option<ReadJob>,
}

impl FileRead {
    fn new(lease: BulkRead, workers: Arc<Semaphore>) -> Self {
        Self {
            lease: Arc::new(lease),
            workers,
            offset: 0,
            bytes: io::Cursor::new(Vec::new()),
            job: None,
        }
    }
}

impl AsyncRead for FileRead {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let capacity = output.remaining();
        if capacity == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.bytes.fill_buf()?.is_empty() {
            if self.job.is_none() {
                self.job = Some(read_file(
                    self.lease.clone(),
                    self.workers.clone(),
                    self.offset,
                    capacity.min(BULK_CHUNK_BYTES),
                ));
            }
            let job = self.job.as_mut().expect("file read job");
            let bytes = std::task::ready!(job.as_mut().poll(cx));
            self.job = None;
            self.bytes = io::Cursor::new(bytes?);
        }
        let bytes = self.bytes.fill_buf()?;
        let count = capacity.min(bytes.len());
        output.put_slice(&bytes[..count]);
        self.bytes.consume(count);
        self.offset += count as u64;
        Poll::Ready(Ok(()))
    }
}

fn read_file(
    lease: Arc<BulkRead>,
    workers: Arc<Semaphore>,
    offset: u64,
    capacity: usize,
) -> ReadJob {
    Box::pin(async move {
        let permit = workers.acquire_owned().await.map_err(io::Error::other)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let Payload::FileDownload(file) = &lease.entry.data else {
                return Err(io::Error::other("resource is not a file download"));
            };
            let mut bytes = vec![0; capacity];
            let count = loop {
                match file.read_at(&mut bytes, offset) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => break result?,
                }
            };
            bytes.truncate(count);
            Ok(bytes)
        })
        .await
        .map_err(io::Error::other)?
    })
}

fn completed_upload(entry: &Entry) -> Result<CompletedUpload, BulkResourceError> {
    let Payload::Upload { completed, .. } = &entry.data else {
        return Err(BulkResourceError::Unavailable);
    };
    completed
        .lock()
        .map_err(|_| BulkResourceError::Poisoned)?
        .clone()
        .ok_or(BulkResourceError::Busy)
}

type WriteJob = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

struct DiskUpload {
    file: Arc<File>,
    lease: Arc<BulkUpload>,
    workers: Arc<Semaphore>,
    offset: u64,
    job: Option<WriteJob>,
}

impl AsyncWrite for DiskUpload {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        std::task::ready!(self.as_mut().poll_flush(cx))?;
        let count = bytes.len().min(BULK_CHUNK_BYTES);
        if count == 0 {
            return Poll::Ready(Ok(0));
        }
        let bytes = bytes[..count].to_vec();
        let file = self.file.clone();
        let lease = self.lease.clone();
        let workers = self.workers.clone();
        let offset = self.offset;
        self.job = Some(Box::pin(async move {
            let permit = workers.acquire_owned().await.map_err(io::Error::other)?;
            tokio::task::spawn_blocking(move || {
                // The file and ticket remain live through the actual write.
                let (_permit, _lease) = (permit, lease);
                let file = file;
                file.write_all_at(&bytes, offset)
            })
            .await
            .map_err(io::Error::other)?
        }));
        self.offset += count as u64;
        Poll::Ready(Ok(count))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Some(job) = &mut self.job else {
            return Poll::Ready(Ok(()));
        };
        let written = std::task::ready!(job.as_mut().poll(cx));
        self.job = None;
        Poll::Ready(written)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

impl BulkUpload {
    pub fn descriptor(&self) -> &BulkDescriptor {
        &self.entry.descriptor
    }
    pub async fn receive<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        self,
        channel: BulkChannel<R, W>,
        limits: BulkTransferLimits,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let descriptor = self.entry.descriptor.clone();
        let mut stopped = self.entry.stopped.subscribe();
        let session =
            self.entry.session.upgrade().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Interrupted, "upload session closed")
            })?;
        let mut session_stopped = session.stopped.subscribe();
        let expiry = self.entry.expires;
        let interrupted = async move {
            tokio::select! {
                () = cancel => {},
                _ = stopped.wait_for(|value| *value) => {},
                _ = session_stopped.wait_for(|value| *value) => {},
                _ = tokio::time::sleep_until(expiry) => {},
            }
        };
        let receiving = async move {
            if matches!(
                self.entry.data,
                Payload::Upload {
                    backing: UploadBacking::Disk,
                    ..
                }
            ) {
                let lease = Arc::new(self);
                let workers = session.inner.captures.clone();
                let permit = workers
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(io::Error::other)?;
                let endpoint = session.inner.endpoint.clone();
                let opening = lease.clone();
                let file = tokio::task::spawn_blocking(move || {
                    let (_permit, _lease) = (permit, opening);
                    open_unlinked_file(endpoint.paths().directory())
                })
                .await
                .map_err(io::Error::other)??;
                let writer = DiskUpload {
                    file: Arc::new(file),
                    lease,
                    workers,
                    offset: 0,
                    job: None,
                };
                channel
                    .receive_and_commit(
                        writer,
                        descriptor,
                        limits,
                        |writer| async move {
                            writer.lease.complete(CompletedUpload::Disk(writer.file))
                        },
                        pending(),
                    )
                    .await
            } else {
                let mut buffer = UploadBuffer {
                    bytes: Vec::new(),
                    _receiver: self,
                };
                buffer
                    .bytes
                    .try_reserve_exact(descriptor.length as usize)
                    .map_err(io::Error::other)?;
                channel
                    .receive_and_commit(
                        buffer,
                        descriptor,
                        limits,
                        |buffer| async move {
                            buffer
                                ._receiver
                                .complete(CompletedUpload::Memory(Arc::new(buffer.bytes)))
                        },
                        pending(),
                    )
                    .await
            }
        };
        tokio::select! {
            biased;
            () = interrupted => Err(io::Error::new(io::ErrorKind::Interrupted, "upload cancelled")),
            result = receiving => result,
        }
    }

    fn complete(&self, data: CompletedUpload) -> io::Result<()> {
        let entry = &self.entry;
        let session = entry
            .session
            .upgrade()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "upload session closed"))?;
        let state = session
            .inner
            .state
            .lock()
            .map_err(|_| io::Error::other("resource state poisoned"))?;
        if !session.open.load(Ordering::Acquire)
            || !session.inner.accepting.load(Ordering::Acquire)
            || entry.expires <= Instant::now()
            || !state
                .tickets
                .get(&self.ticket)
                .is_some_and(|live| Arc::ptr_eq(live, entry))
        {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "upload revoked"));
        }
        let Payload::Upload { completed, .. } = &entry.data else {
            return Err(io::Error::other("resource is not an upload"));
        };
        let mut slot = completed
            .lock()
            .map_err(|_| io::Error::other("upload state poisoned"))?;
        if slot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "upload already completed",
            ));
        }
        *slot = Some(data);
        Ok(())
    }
}

#[cfg(test)]
mod upload_worker_tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, path::Path, sync::Condvar};

    struct OpenGate(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }
    // Private fixture sessions isolate worker accounting. Native document RPC
    // tests exercise real admission and verified transfer separately.
    fn session(resources: &BulkResources) -> BulkSession {
        let id = next_id(&mut resources.inner.state.lock().unwrap()).unwrap();
        resources.inner.budget.lock().unwrap().usage.sessions += 1;
        BulkSession {
            session: Arc::new(Session {
                id,
                owner: SessionOwner::LocalDevice("worker-fixture".into()),
                open: AtomicBool::new(true),
                stopped: watch::channel(false).0,
                inner: resources.inner.clone(),
                tunnel_slots: Arc::new(Semaphore::new(MAX_SESSION_TUNNELS)),
            }),
        }
    }

    #[test]
    fn an_idle_stop_waits_for_a_connection_that_is_being_admitted() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _runtime = runtime.enter();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let resources = endpoint.open_bulk_resources().unwrap();

        let arrival = resources.arrival().expect("a running runtime admits");
        assert!(!resources.close_if_membership(0, None).unwrap());
        drop(arrival);
        assert!(resources.close_if_membership(0, None).unwrap());
        assert!(
            resources.arrival().is_none(),
            "a stopping runtime turns away"
        );
        resources.resume_failed_stop();
        assert!(resources.arrival().is_some());

        // The machine asks at the door, which does not keep the workspace.
        let door = resources.door();
        let arrival = door.arrival().expect("a running workspace takes one");
        assert!(!resources.close_if_membership(0, None).unwrap());
        drop(arrival);
        assert!(resources.close_if_membership(0, None).unwrap());
        assert!(door.arrival().is_none(), "a stopping workspace takes none");
        drop(resources);
        config.acquire_local_endpoint().unwrap();
        assert!(door.arrival().is_none());
    }

    #[test]
    fn pdf_capture_keeps_regular_session_quota_under_the_shared_runtime_budget() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _runtime = runtime.enter();
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let resources = endpoint.open_bulk_resources().unwrap();
        let owner = session(&resources);
        let other = session(&resources);
        let pdf_bytes = MAX_FILE_PDF_CAPTURE_BYTES as usize;

        assert!(matches!(
            reserve(
                &owner.session,
                MAX_SESSION_BYTES + 1,
                ResourceKind::Ordinary
            ),
            Err(BulkResourceError::Capacity)
        ));
        let pdf = reserve(&owner.session, pdf_bytes, ResourceKind::PdfCapture).unwrap();
        assert!(matches!(
            reserve(&owner.session, 1, ResourceKind::PdfCapture),
            Err(BulkResourceError::Capacity)
        ));
        let ordinary = reserve(&owner.session, MAX_SESSION_BYTES, ResourceKind::Ordinary).unwrap();
        let remaining = reserve(
            &other.session,
            MAX_BYTES - pdf_bytes - MAX_SESSION_BYTES,
            ResourceKind::Ordinary,
        )
        .unwrap();
        assert_eq!(resources.usage().unwrap().bytes, MAX_BYTES);
        assert!(matches!(
            reserve(&other.session, 1, ResourceKind::PdfCapture),
            Err(BulkResourceError::Capacity)
        ));
        drop(pdf);
        let replacement = reserve(&other.session, pdf_bytes, ResourceKind::PdfCapture).unwrap();
        assert_eq!(resources.usage().unwrap().bytes, MAX_BYTES);
        drop((ordinary, remaining, replacement));
        assert_eq!(resources.usage().unwrap().bytes, 0);
        assert_eq!(resources.usage().unwrap().resources, 0);
    }

    struct GatedTickets {
        entered: tokio::sync::mpsc::UnboundedSender<()>,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }
    impl BulkTicketSource for GatedTickets {
        fn fresh(&self) -> io::Result<[u8; 16]> {
            self.entered.send(()).unwrap();
            let mut open = self.gate.0.lock().unwrap();
            while !*open {
                open = self.gate.1.wait(open).unwrap();
            }
            Ok([81; 16])
        }
    }
    #[test]
    fn cancelled_reservation_releases_its_late_unobserved_publication() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("project");
                    fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                    let gate = Arc::new((Mutex::new(false), Condvar::new()));
                    let unblock = OpenGate(gate.clone());
                    let (entered, mut observed) = tokio::sync::mpsc::unbounded_channel();
                    let resources = endpoint
                        .open_bulk_resources_with_tickets(Arc::new(GatedTickets { entered, gate }))
                        .unwrap();
                    let owner = session(&resources);
                    let capture = owner.publisher().capture().unwrap();
                    let task = tokio::spawn(capture.reserve_upload(123, [0; 32]));
                    observed.recv().await.unwrap();
                    task.abort();
                    assert!(matches!(task.await, Err(error) if error.is_cancelled()));
                    assert_eq!(resources.usage().unwrap().bytes, 123);
                    drop(unblock);
                    // Keep admission open: successful late reservations must be
                    // revoked by their unobserved publication guard, not shutdown.
                    while resources.usage().unwrap().resources != 0 {
                        tokio::task::yield_now().await;
                    }
                    let _idle = resources
                        .inner
                        .captures
                        .clone()
                        .acquire_many_owned(MAX_CAPTURES)
                        .await
                        .unwrap();
                    assert_eq!(resources.usage().unwrap().bytes, 0);
                    drop(owner);
                })
                .await
                .expect("cancelled reservation fixture deadline");
            });
    }
    #[test]
    fn cancelled_native_work_retains_capture_capacity_and_endpoint_until_drained() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let resources = Arc::new(config.acquire_local_endpoint().unwrap())
                        .open_bulk_resources()
                        .unwrap();
                    let owner = session(&resources);
                    let gate = Arc::new((Mutex::new(false), Condvar::new()));
                    let unblock = OpenGate(gate.clone());
                    let (entered, mut observed) = tokio::sync::mpsc::unbounded_channel();
                    let mut jobs = Vec::new();
                    for _ in 0..MAX_CAPTURES {
                        let gate = gate.clone();
                        let entered = entered.clone();
                        jobs.push(tokio::spawn(owner.publisher().capture().unwrap().work(
                            move || {
                                entered.send(()).unwrap();
                                let mut open = gate.0.lock().unwrap();
                                while !*open {
                                    open = gate.1.wait(open).unwrap();
                                }
                            },
                        )));
                    }
                    for _ in 0..MAX_CAPTURES {
                        observed.recv().await.unwrap();
                    }
                    for job in jobs {
                        job.abort();
                        assert!(job.await.unwrap_err().is_cancelled());
                    }
                    assert!(matches!(
                        owner.publisher().capture(),
                        Err(BulkResourceError::Capacity)
                    ));
                    assert!(config.acquire_local_endpoint().is_err());
                    let mut drain = Box::pin(resources.shutdown());
                    std::future::poll_fn(|cx| {
                        assert!(drain.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    drop(unblock);
                    drain.await.unwrap();
                    assert_eq!(resources.usage().unwrap().bytes, 0);
                    drop(owner);
                    drop(resources);
                    assert!(config.acquire_local_endpoint().is_ok());
                })
                .await
                .expect("native worker cancellation deadline");
            });
    }
    #[test]
    fn cancelled_upload_jobs_keep_input_and_worker_charges_until_actual_work_exits() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("project");
                    fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                    let resources = endpoint.open_bulk_resources().unwrap();
                    let owners = [
                        session(&resources),
                        session(&resources),
                        session(&resources),
                    ];
                    let gate = Arc::new((Mutex::new(false), Condvar::new()));
                    let unblock = OpenGate(gate.clone());
                    let (entered, mut observed) = tokio::sync::mpsc::unbounded_channel();
                    let mut tasks = Vec::new();
                    let mut handles = Vec::new();
                    for index in 0..4 {
                        let publisher = owners[index / 2].publisher();
                        let handle = publisher
                            .reserve_upload(1, Sha256::digest([1]).into())
                            .unwrap();
                        let entry =
                            resources.inner.state.lock().unwrap().tickets[&handle.ticket].clone();
                        let Payload::Upload { completed, .. } = &entry.data else {
                            unreachable!()
                        };
                        *completed.lock().unwrap() =
                            Some(CompletedUpload::Memory(Arc::new(vec![1])));
                        drop(entry);
                        let input = publisher.uploaded(&handle).unwrap();
                        let capture = publisher.capture().unwrap();
                        let gate = gate.clone();
                        let entered = entered.clone();
                        tasks.push(tokio::spawn(capture.process_uploaded(
                            input,
                            move |bytes| {
                                entered.send(()).unwrap();
                                let mut open = gate.0.lock().unwrap();
                                while !*open {
                                    open = gate.1.wait(open).unwrap();
                                }
                                bytes.len()
                            },
                        )));
                        handles.push((publisher, handle));
                    }
                    for _ in 0..4 {
                        observed.recv().await.unwrap();
                    }
                    for task in tasks {
                        task.abort();
                        assert!(task.await.unwrap_err().is_cancelled());
                    }
                    assert!(matches!(
                        owners[2].publisher().capture(),
                        Err(BulkResourceError::Capacity)
                    ));
                    for (publisher, handle) in handles {
                        assert!(publisher.release(&handle).unwrap());
                    }
                    drop(owners);
                    assert_eq!(resources.usage().unwrap().bytes, 4);
                    drop(unblock);
                    resources.shutdown().await.unwrap();
                    assert_eq!(resources.usage().unwrap().bytes, 0);
                    assert_eq!(resources.usage().unwrap().sessions, 0);
                })
                .await
                .expect("upload worker fixture deadline");
            });
    }

    #[test]
    fn cancelled_byte_captures_retain_workers_and_shutdown_drains_actual_work() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    for shutdown in [false, true] {
                        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                        let root = fixture.root().join("p");
                        fs::create_dir(&root).unwrap();
                        let config =
                            crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                        let resources = Arc::new(config.acquire_local_endpoint().unwrap())
                            .open_bulk_resources()
                            .unwrap();
                        let owner = session(&resources);
                        let publisher = owner.publisher();
                        let gate = Arc::new((Mutex::new(false), Condvar::new()));
                        let unblock = OpenGate(gate.clone());
                        let (entered, mut observed) = tokio::sync::mpsc::unbounded_channel();
                        let mut jobs = Vec::new();
                        for _ in 0..MAX_CAPTURES {
                            let entered = entered.clone();
                            let gate = gate.clone();
                            jobs.push(tokio::spawn(publisher.capture().unwrap().publish_bytes(
                                move || {
                                    entered.send(()).unwrap();
                                    let mut open = gate.0.lock().unwrap();
                                    while !*open {
                                        open = gate.1.wait(open).unwrap();
                                    }
                                    Ok::<_, io::Error>(vec![7; 1024])
                                },
                            )));
                        }
                        for _ in 0..MAX_CAPTURES {
                            observed.recv().await.unwrap();
                        }
                        for job in jobs {
                            job.abort();
                            assert!(matches!(job.await, Err(error) if error.is_cancelled()));
                        }
                        assert!(matches!(
                            publisher.capture(),
                            Err(BulkResourceError::Capacity)
                        ));
                        assert!(
                            config.acquire_local_endpoint().is_err(),
                            "actual work retains endpoint lease"
                        );
                        let mut drain = Box::pin(resources.shutdown());
                        if shutdown {
                            std::future::poll_fn(|cx| {
                                assert!(drain.as_mut().poll(cx).is_pending());
                                Poll::Ready(())
                            })
                            .await;
                            assert!(matches!(
                                publisher.capture(),
                                Err(BulkResourceError::Closed)
                            ));
                        }
                        drop(unblock);
                        if shutdown {
                            drain.await.unwrap();
                        } else {
                            // Keep admission open: late successful publications
                            // must revoke themselves when their waiter is gone.
                            let _idle = resources
                                .inner
                                .captures
                                .clone()
                                .acquire_many_owned(MAX_CAPTURES)
                                .await
                                .unwrap();
                        }
                        // Tokio may dispose of an unobserved worker result just
                        // after the closure releases its capture permit.
                        while resources.usage().unwrap().resources != 0 {
                            tokio::task::yield_now().await;
                        }
                        assert_eq!(resources.usage().unwrap().resources, 0);
                        assert_eq!(resources.usage().unwrap().bytes, 0);
                        drop(owner);
                    }
                })
                .await
                .expect("byte capture worker fixture deadline");
            });
    }
}
