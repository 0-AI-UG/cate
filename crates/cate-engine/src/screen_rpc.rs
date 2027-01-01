use crate::terminal_screen::vt::VtTap;
use crate::{
    BulkCapture, BulkPublication, BulkResourceError, BulkSession, ScreenPublisher, TrustError,
    TrustHandle, TrustedProcessError, TrustedProcessId, terminal_screen::ScrollPosition,
};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod, screen_rpc as rpc,
    terminal_screen::{Cursor, ScreenEncoding},
};
use cate_transport::{RpcRequest, RpcService};
use std::{
    collections::BTreeMap,
    os::unix::process::ExitStatusExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
/// Four clients that show every terminal of the workspace.
pub const MAX_SCREEN_VIEWERS: usize = 4 * PER_CONTROL;
pub const MAX_SCREEN_RETAINED_BYTES: usize = 128 * 1024 * 1024;
pub const SCREEN_SCRATCH_BYTES: usize = 64 * 1024 * 1024;
const PER_CONTROL: usize = rpc::MAX_VIEWS;
/// How long a screen waits for the frames before it, and how often it asks.
const TURN_WAIT: Duration = Duration::from_secs(3);
const TURN_POLL: Duration = Duration::from_millis(10);
/// The least time between two frames of one viewer while nobody types.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// The same for a viewer that does not show the screen. Its client asks anew
/// once it does, which is answered as a visible one.
const HIDDEN_INTERVAL: Duration = Duration::from_secs(1);
/// When a viewer got its last frame, and how much had been typed by then.
type Sent = Option<(tokio::time::Instant, u64)>;
/// Holds the next frame until it is due. What a person types shows at once
/// where the screen is seen.
async fn pace(
    sent: Sent,
    hidden: bool,
    changes: &mut watch::Receiver<crate::terminal_screen::ScreenRevision>,
) {
    let Some((at, inputs)) = sent else { return };
    let due = at
        + if hidden {
            HIDDEN_INTERVAL
        } else {
            FRAME_INTERVAL
        };
    while changes.borrow_and_update().inputs == inputs || hidden {
        tokio::select! {
            () = tokio::time::sleep_until(due) => return,
            changed = changes.changed() => if changed.is_err() { return },
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFeedUsage {
    pub viewers: usize,
    pub retained_bytes: usize,
    pub scratch_jobs: usize,
}
struct Budget {
    views: AtomicUsize,
    bytes: AtomicUsize,
    scratch: Arc<Semaphore>,
}
#[derive(Clone)]
pub struct ScreenFeedMonitor(Arc<Budget>);
impl ScreenFeedMonitor {
    pub fn usage(&self) -> ScreenFeedUsage {
        ScreenFeedUsage {
            viewers: self.0.views.load(Ordering::Acquire),
            retained_bytes: self.0.bytes.load(Ordering::Acquire),
            scratch_jobs: 1 - self.0.scratch.available_permits(),
        }
    }
}
#[derive(Clone)]
pub(crate) struct ScreenFeeds {
    trust: TrustHandle,
    budget: Arc<Budget>,
}
impl ScreenFeeds {
    pub(crate) fn new(trust: TrustHandle) -> Self {
        Self {
            trust,
            budget: Arc::new(Budget {
                views: AtomicUsize::new(0),
                bytes: AtomicUsize::new(0),
                scratch: Arc::new(Semaphore::new(1)),
            }),
        }
    }
    pub(crate) fn monitor(&self) -> ScreenFeedMonitor {
        ScreenFeedMonitor(self.budget.clone())
    }
    /// `screen` is the device of the connection, for the viewers it keeps
    /// from sizing a terminal.
    pub(crate) fn service(
        &self,
        bulk: Option<Arc<BulkSession>>,
        connection: u64,
        screen: Option<rpc::Holder>,
    ) -> ScreenService {
        ScreenService {
            connection,
            screen: screen.unwrap_or_else(|| rpc::Holder {
                name: "another screen".into(),
                kind: cate_protocol::DeviceKind::Computer,
            }),
            feeds: self.clone(),
            bulk,
            views: Mutex::new(Views {
                high_water: 0,
                entries: BTreeMap::new(),
            }),
        }
    }
}
struct Count(Arc<Budget>);
impl Count {
    fn new(budget: Arc<Budget>) -> Result<Self, Failure> {
        budget
            .views
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_SCREEN_VIEWERS).then_some(n + 1)
            })
            .map_err(|_| Failure::Busy)?;
        Ok(Self(budget))
    }
}
impl Drop for Count {
    fn drop(&mut self) {
        self.0.views.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Charge {
    budget: Arc<Budget>,
    bytes: usize,
}
impl Charge {
    fn resize(&mut self, bytes: usize) -> Result<(), Failure> {
        self.budget
            .bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |total| {
                total
                    .checked_sub(self.bytes)
                    .and_then(|n| n.checked_add(bytes))
                    .filter(|n| *n <= MAX_SCREEN_RETAINED_BYTES)
            })
            .map_err(|_| Failure::Busy)?;
        self.bytes = bytes;
        Ok(())
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
/// A viewer that reads VT output.
#[derive(Default)]
struct Vt {
    tap: Option<Arc<VtTap>>,
    acked: Option<Cursor>,
    /// Sent and not yet asked past.
    sent: Option<rpc::ScreenReply>,
    exit_sent: bool,
}
struct State {
    vt: Vt,
    publisher: ScreenPublisher,
    position: ScrollPosition,
    publication: Option<BulkPublication>,
    reply: Option<rpc::ScreenReply>,
    changes: Option<watch::Receiver<crate::terminal_screen::ScreenRevision>>,
    screen_open: Option<watch::Receiver<bool>>,
    // Release accounting only after the actual owned state is dropped.
    charge: Charge,
    sent: Sent,
}
fn screen_retired(open: Option<&watch::Receiver<bool>>) -> bool {
    open.is_some_and(|open| !*open.borrow())
}
struct Slot {
    terminal: u64,
    vt: Option<u16>,
    history_offset: u16,
    measured_at: Option<u64>,
    open: AtomicBool,
    busy: AtomicBool,
    closed: watch::Sender<bool>,
    state: Mutex<State>,
    _count: Count,
}
impl Slot {
    fn close(&self) {
        self.open.store(false, Ordering::Release);
        self.closed.send_replace(true);
    }
    fn lease(self: &Arc<Self>) -> Result<Busy, Failure> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Failure::Busy)?;
        if !self.open.load(Ordering::Acquire) {
            self.busy.store(false, Ordering::Release);
            return Err(Failure::Gone);
        }
        Ok(Busy(self.clone()))
    }
}
struct Busy(Arc<Slot>);
impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}
struct Preparation {
    capture: BulkCapture,
    _scratch: OwnedSemaphorePermit,
    _busy: Busy,
}
/// Small bytes go in the reply; larger ones are published to be fetched.
fn content(
    publisher: &crate::BulkPublisher,
    bytes: Vec<u8>,
) -> Result<(rpc::ScreenContent, Option<BulkPublication>), Failure> {
    if bytes.len() <= rpc::MAX_INLINE_BYTES {
        return Ok((rpc::ScreenContent::Inline(bytes), None));
    }
    let publication = publisher.publish_owned(bytes).map_err(Failure::from)?;
    let handle = publication.handle().clone();
    Ok((rpc::ScreenContent::Bulk(handle), Some(publication)))
}
struct PreparedInput {
    shown: (tokio::time::Instant, u64),
    frame: cate_protocol::terminal_screen::Frame,
    position: ScrollPosition,
    exit: Option<std::process::ExitStatus>,
    slot: Arc<Slot>,
    publisher: crate::BulkPublisher,
    _busy: Busy,
    _scratch: OwnedSemaphorePermit,
}
impl PreparedInput {
    fn publish(self, view: u64) -> Result<rpc::ScreenReply, Failure> {
        if !self.slot.open.load(Ordering::Acquire) {
            return Err(Failure::Gone);
        }
        let mut state = self.slot.state.try_lock().map_err(|_| Failure::Busy)?;
        if screen_retired(state.screen_open.as_ref()) {
            return Err(Failure::Gone);
        }
        let cursor = self.frame.cursor.clone();
        let position = self.position.shown(&self.frame);
        let mut proposal = (state.publisher.propose(self.frame))
            .map_err(|_| Failure::Busy)?
            .ok_or(Failure::Conflict)?;
        let bytes = std::mem::take(&mut proposal.bytes);
        let inline = if bytes.len() <= rpc::MAX_INLINE_BYTES {
            bytes.len()
        } else {
            0
        };
        let (content, publication) = content(&self.publisher, bytes)?;
        let exit = self.exit.map(|status| rpc::ScreenExit {
            code: status.code().and_then(|n| u32::try_from(n).ok()),
            signal: status.signal().and_then(|n| u16::try_from(n).ok()),
        });
        if exit.is_some_and(|e| !e.valid()) {
            return Err(Failure::Internal);
        }
        let reply = rpc::ScreenReply::Update {
            view,
            cursor,
            frame: content,
            exit,
            reset: None,
        };
        if !self.slot.open.load(Ordering::Acquire) || screen_retired(state.screen_open.as_ref()) {
            return Err(Failure::Gone);
        }
        // An inline reply is kept until it is acknowledged.
        let retained = state.publisher.retained_with(&proposal) + inline;
        state.charge.resize(retained)?;
        state.publisher.install(proposal);
        state.position = position;
        state.publication = publication;
        state.reply = Some(reply.clone());
        state.sent = Some(self.shown);
        Ok(reply)
    }
}
struct Views {
    high_water: u64,
    entries: BTreeMap<u64, Arc<Slot>>,
}
pub(crate) struct ScreenService {
    feeds: ScreenFeeds,
    bulk: Option<Arc<BulkSession>>,
    connection: u64,
    screen: rpc::Holder,
    views: Mutex<Views>,
}
#[derive(Clone, Copy)]
enum Failure {
    Invalid,
    Conflict,
    Busy,
    Gone,
    Unauthorized,
    Internal,
}
impl From<BulkResourceError> for Failure {
    fn from(error: BulkResourceError) -> Self {
        match error {
            BulkResourceError::Closed | BulkResourceError::Unavailable => Self::Gone,
            BulkResourceError::Unauthorized => Self::Unauthorized,
            _ => Self::Busy,
        }
    }
}
impl From<TrustedProcessError> for Failure {
    fn from(error: TrustedProcessError) -> Self {
        match error {
            TrustedProcessError::Capacity | TrustedProcessError::Trust(TrustError::Capacity) => {
                Self::Busy
            }
            TrustedProcessError::Unknown
            | TrustedProcessError::Closing
            | TrustedProcessError::Trust(TrustError::Stopped) => Self::Gone,
            TrustedProcessError::Projection(
                cate_protocol::terminal_screen::ScreenError::Exhausted,
            ) => Self::Gone,
            TrustedProcessError::Projection(_) => Self::Busy,
            _ => Self::Internal,
        }
    }
}
impl Failure {
    fn reply(self) -> Reply {
        let (code, message) = match self {
            Self::Invalid => (RpcErrorCode::InvalidRequest, "invalid screen request"),
            Self::Conflict => (RpcErrorCode::Conflict, "screen cursor or viewer conflict"),
            Self::Busy => (RpcErrorCode::ResourceExhausted, "screen resources busy"),
            Self::Gone => (RpcErrorCode::Gone, "screen viewer unavailable"),
            Self::Unauthorized => (
                RpcErrorCode::Unauthorized,
                "workspace device admission required",
            ),
            Self::Internal => (RpcErrorCode::Internal, "screen feed failed"),
        };
        Reply::Error(RpcError {
            code,
            message: message.into(),
        })
    }
}
impl ScreenService {
    /// The view's slot, and whether the request just made it visible.
    fn admit(&self, request: &rpc::ScreenNext) -> Result<Arc<Slot>, Failure> {
        let mut views = self.views.lock().map_err(|_| Failure::Internal)?;
        if let Some(slot) = views.entries.get(&request.view) {
            return if slot.terminal == request.terminal
                && slot.history_offset == request.history_offset
                && slot.measured_at == request.measured_at
                && slot.vt == request.vt
            {
                Ok(slot.clone())
            } else {
                Err(Failure::Conflict)
            };
        }
        if request.view <= views.high_water || request.after.is_some() {
            return Err(Failure::Conflict);
        }
        if views.entries.len() >= PER_CONTROL {
            return Err(Failure::Busy);
        }
        let count = Count::new(self.feeds.budget.clone())?;
        let slot = Arc::new(Slot {
            terminal: request.terminal,
            vt: request.vt,
            history_offset: request.history_offset,
            measured_at: request.measured_at,
            open: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            closed: watch::channel(false).0,
            state: Mutex::new(State {
                vt: Vt::default(),
                publisher: ScreenPublisher::with_encoding(ScreenEncoding::Binary),
                position: ScrollPosition::new(request.history_offset, request.measured_at),
                publication: None,
                reply: None,
                changes: None,
                screen_open: None,
                sent: None,
                charge: Charge {
                    budget: self.feeds.budget.clone(),
                    bytes: 0,
                },
            }),
            _count: count,
        });
        views.high_water = request.view;
        views.entries.insert(request.view, slot.clone());
        Ok(slot)
    }
    fn close(&self, view: u64) -> Result<bool, Failure> {
        let mut views = self.views.lock().map_err(|_| Failure::Internal)?;
        views.high_water = views.high_water.max(view);
        if let Some(slot) = views.entries.remove(&view) {
            slot.close();
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn retire(&self, view: u64, slot: &Arc<Slot>) {
        slot.close();
        if let Ok(mut views) = self.views.lock()
            && views
                .entries
                .get(&view)
                .is_some_and(|current| Arc::ptr_eq(current, slot))
        {
            views.entries.remove(&view);
        }
    }
    async fn next(&self, request: rpc::ScreenNext) -> Result<rpc::ScreenReply, Failure> {
        if !request.valid() {
            return Err(Failure::Invalid);
        }
        let bulk = self.bulk.as_ref().ok_or(Failure::Unauthorized)?;
        let slot = self.admit(&request)?;
        let mut busy = slot.lease()?;
        let mut turn = None;
        let result = loop {
            let result = self.next_owned(&request, bulk, slot.clone(), busy).await;
            if !matches!(result, Err(Failure::Busy)) {
                break result;
            }
            // Many screens change at once, and a connection reads two frames
            // at a time: the others wait here instead of being refused.
            let deadline = *turn.get_or_insert_with(|| tokio::time::Instant::now() + TURN_WAIT);
            if tokio::time::Instant::now() >= deadline {
                break result;
            }
            tokio::time::sleep(TURN_POLL).await;
            busy = slot.lease()?;
        };
        if matches!(result, Err(Failure::Gone | Failure::Internal)) {
            self.retire(request.view, &slot);
        }
        result
    }
    async fn next_owned(
        &self,
        request: &rpc::ScreenNext,
        bulk: &Arc<BulkSession>,
        slot: Arc<Slot>,
        busy: Busy,
    ) -> Result<rpc::ScreenReply, Failure> {
        if request.vt.is_some() {
            return self.next_vt(request, bulk, slot, busy).await;
        }
        let publisher = bulk.publisher();
        let mut closed = slot.closed.subscribe();
        let (baseline, position, changes, screen_open, sent) = {
            let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
            if screen_retired(state.screen_open.as_ref()) {
                return Err(Failure::Gone);
            }
            if let Some(pending) = state.publisher.pending_cursor().cloned() {
                if request.after.as_ref() == Some(&pending) {
                    state
                        .publisher
                        .acknowledge(&pending)
                        .map_err(|_| Failure::Conflict)?;
                    state.publication = None;
                    state.reply = None;
                    let bytes = state.publisher.retained_bytes();
                    state.charge.resize(bytes)?;
                } else {
                    if request.after.as_ref() != state.publisher.acknowledged_cursor() {
                        return Err(Failure::Conflict);
                    }
                    if let Some(publication) = &state.publication
                        && !publisher.available(publication.handle())
                    {
                        return Err(Failure::Gone);
                    }
                    return state.reply.clone().ok_or(Failure::Internal);
                }
            }
            if request.after.as_ref() != state.publisher.acknowledged_cursor() {
                return Err(Failure::Conflict);
            }
            (
                state.publisher.acknowledged_cursor().cloned(),
                state.position,
                state.changes.clone(),
                state.screen_open.clone(),
                state.sent,
            )
        };
        let id = TrustedProcessId::from_number(slot.terminal);
        let (mut changes, mut screen_open, busy) = match changes {
            Some(changes) => (changes, screen_open, busy),
            None => {
                let (changes, screen_open, busy) = self
                    .feeds
                    .trust
                    .watch_terminal_guarded(id, busy)
                    .await
                    .map_err(Failure::from)?;
                if !slot.open.load(Ordering::Acquire) || screen_retired(screen_open.as_ref()) {
                    return Err(Failure::Gone);
                }
                {
                    let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
                    state.changes = Some(changes.clone());
                    state.screen_open = screen_open.clone();
                }
                (changes, screen_open, busy)
            }
        };
        let holders = self.feeds.trust.holders();
        let viewer = (self.connection, request.viewer);
        let mut held = holders.see(slot.terminal, viewer, !request.hidden, &self.screen);
        if let Some(cursor) = &baseline {
            let changed = async {
                loop {
                    if *closed.borrow_and_update()
                        || !slot.open.load(Ordering::Acquire)
                        || screen_open
                            .as_mut()
                            .is_some_and(|open| !*open.borrow_and_update())
                    {
                        return Err(Failure::Gone);
                    }
                    held.borrow_and_update();
                    let holding = holders.holding(slot.terminal, viewer);
                    if request.told != holding {
                        return Ok(Some(holding));
                    }
                    let observed = *changes.borrow_and_update();
                    if observed.exhausted {
                        return Err(Failure::Gone);
                    }
                    if observed.revision > cursor.revision {
                        return Ok(None);
                    }
                    tokio::select! {
                        result = changes.changed() => result.map_err(|_| Failure::Gone)?,
                        result = closed.changed() => result.map_err(|_| Failure::Gone)?,
                        result = held.changed() => result.map_err(|_| Failure::Gone)?,
                        () = async {
                            match &mut screen_open {
                                Some(open) => { let _ = open.changed().await; }
                                None => std::future::pending().await,
                            }
                        } => return Err(Failure::Gone),
                    }
                }
            };
            match tokio::time::timeout(Duration::from_secs(25), changed).await {
                Ok(result) => {
                    if let Some(holding) = result? {
                        return Ok(rpc::ScreenReply::Held {
                            view: request.view,
                            cursor: cursor.clone(),
                            holding,
                        });
                    }
                }
                Err(_) => {
                    if screen_retired(screen_open.as_ref()) {
                        return Err(Failure::Gone);
                    }
                    return Ok(rpc::ScreenReply::Idle {
                        view: request.view,
                        cursor: cursor.clone(),
                    });
                }
            }
        }
        pace(sent, request.hidden, &mut changes).await;
        let shown = (tokio::time::Instant::now(), changes.borrow().inputs);
        let capture = publisher.capture().map_err(Failure::from)?;
        let scratch = self
            .feeds
            .budget
            .scratch
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::Busy)?;
        let guard = Preparation {
            capture,
            _scratch: scratch,
            _busy: busy,
        };
        let (frame, exit, guard) = self
            .feeds
            .trust
            .terminal_frame_guarded(id, position, guard)
            .await
            .map_err(Failure::from)?;
        let Preparation {
            capture,
            _scratch: scratch,
            _busy: busy,
        } = guard;
        let view = request.view;
        // A screen that took the terminal meanwhile may have resized it: the
        // viewer is told who has it before it gets that size.
        if let Some(cursor) = &baseline {
            let holding = holders.holding(slot.terminal, viewer);
            if request.told != holding {
                return Ok(rpc::ScreenReply::Held {
                    view,
                    cursor: cursor.clone(),
                    holding,
                });
            }
        }
        let input = PreparedInput {
            shown,
            frame,
            position,
            exit,
            slot,
            publisher,
            _busy: busy,
            _scratch: scratch,
        };
        capture
            .work(move || input.publish(view))
            .await
            .map_err(Failure::from)?
    }
}
impl ScreenService {
    /// The next VT bytes of one viewer: kept until the request that names
    /// them as taken, so none is lost or sent twice.
    async fn next_vt(
        &self,
        request: &rpc::ScreenNext,
        bulk: &Arc<BulkSession>,
        slot: Arc<Slot>,
        mut busy: Busy,
    ) -> Result<rpc::ScreenReply, Failure> {
        let publisher = bulk.publisher();
        let scrollback = request.vt.unwrap_or_default();
        let (acked, mut tap, exit_sent, changes, screen_open, sent) = {
            let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
            if screen_retired(state.screen_open.as_ref()) {
                return Err(Failure::Gone);
            }
            if let Some(sent) = state.vt.sent.clone() {
                let rpc::ScreenReply::Update {
                    cursor,
                    frame,
                    exit,
                    ..
                } = &sent
                else {
                    return Err(Failure::Internal);
                };
                if request.after.as_ref() == Some(cursor) {
                    state.vt.acked = Some(cursor.clone());
                    state.vt.exit_sent |= exit.is_some();
                    state.vt.sent = None;
                    state.publication = None;
                } else if request.after == state.vt.acked
                    && match frame {
                        rpc::ScreenContent::Inline(_) => true,
                        rpc::ScreenContent::Bulk(handle) => publisher.available(handle),
                    }
                {
                    return Ok(sent);
                } else {
                    return Err(Failure::Conflict);
                }
            }
            if request.after != state.vt.acked {
                return Err(Failure::Conflict);
            }
            (
                state.vt.acked.clone(),
                state.vt.tap.clone(),
                state.vt.exit_sent,
                state.changes.clone(),
                state.screen_open.clone(),
                state.sent,
            )
        };
        let id = TrustedProcessId::from_number(slot.terminal);
        let (mut changes, mut screen_open) = match changes {
            Some(changes) => (changes, screen_open),
            None => {
                let (changes, screen_open, back) = self
                    .feeds
                    .trust
                    .watch_terminal_guarded(id, busy)
                    .await
                    .map_err(Failure::from)?;
                busy = back;
                let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
                state.changes = Some(changes.clone());
                state.screen_open = screen_open.clone();
                drop(state);
                (changes, screen_open)
            }
        };
        let holders = self.feeds.trust.holders();
        let viewer = (self.connection, request.viewer);
        let mut held = holders.see(slot.terminal, viewer, !request.hidden, &self.screen);
        let mut closed = slot.closed.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        loop {
            if *closed.borrow_and_update() || !slot.open.load(Ordering::Acquire) {
                return Err(Failure::Gone);
            }
            held.borrow_and_update();
            if let Some(cursor) = &acked {
                let holding = holders.holding(slot.terminal, viewer);
                if request.told != holding {
                    return Ok(rpc::ScreenReply::Held {
                        view: request.view,
                        cursor: cursor.clone(),
                        holding,
                    });
                }
            }
            // The first chunk and a change of holder go at once.
            let paced = sent.filter(|_| acked.is_some());
            pace(paced, request.hidden, &mut changes).await;
            let (seen, inputs) = {
                let now = changes.borrow_and_update();
                (now.revision, now.inputs)
            };
            let (mut read, back) = self
                .feeds
                .trust
                .terminal_vt_guarded(id, tap.clone(), scrollback, busy)
                .await
                .map_err(Failure::from)?;
            busy = back;
            if tap.is_none() {
                tap = Some(read.tap.clone());
                let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
                state.vt.tap = tap.clone();
            }
            let exit = read.exit.filter(|_| !exit_sent);
            if read.chunk.is_some() || exit.is_some() {
                let (reset, mut bytes) = match read.chunk.take() {
                    Some(chunk) => (chunk.reset, chunk.bytes),
                    None => (None, Vec::new()),
                };
                // A terminal ignores this; a transfer cannot be empty.
                if bytes.is_empty() {
                    bytes.push(0);
                }
                let exit = exit.map(|status| rpc::ScreenExit {
                    code: status.code().and_then(|n| u32::try_from(n).ok()),
                    signal: status.signal().and_then(|n| u16::try_from(n).ok()),
                });
                if exit.is_some_and(|e| !e.valid()) {
                    return Err(Failure::Internal);
                }
                let cursor = Cursor {
                    epoch: read.epoch.clone(),
                    terminal: slot.terminal,
                    // Each chunk has a number of its own, which the request
                    // that took it names.
                    revision: acked
                        .as_ref()
                        .map_or(read.revision, |old| read.revision.max(old.revision + 1)),
                    viewport: 0,
                };
                let (content, publication) = content(&publisher, bytes)?;
                let reply = rpc::ScreenReply::Update {
                    view: request.view,
                    cursor,
                    frame: content,
                    exit,
                    reset,
                };
                let mut state = slot.state.try_lock().map_err(|_| Failure::Busy)?;
                state.publication = publication;
                state.vt.sent = Some(reply.clone());
                state.sent = Some((tokio::time::Instant::now(), inputs));
                read.kept();
                return Ok(reply);
            }
            // Only what the parser has moved past can bring something.
            loop {
                if changes.borrow().revision > seen {
                    break;
                }
                if changes.borrow().exhausted {
                    return Err(Failure::Gone);
                }
                tokio::select! {
                    result = changes.changed() => result.map_err(|_| Failure::Gone)?,
                    result = closed.changed() => { result.map_err(|_| Failure::Gone)?; break; }
                    result = held.changed() => { result.map_err(|_| Failure::Gone)?; break; }
                    () = async {
                        match &mut screen_open {
                            Some(open) => { let _ = open.changed().await; }
                            None => std::future::pending().await,
                        }
                    } => return Err(Failure::Gone),
                    () = tokio::time::sleep_until(deadline) => {
                        return match &acked {
                            Some(cursor) => Ok(rpc::ScreenReply::Idle {
                                view: request.view,
                                cursor: cursor.clone(),
                            }),
                            None => Err(Failure::Busy),
                        };
                    }
                }
            }
        }
    }
}
impl Drop for ScreenService {
    fn drop(&mut self) {
        self.feeds.trust.holders().disconnect(self.connection);
        let views = self.views.get_mut().unwrap_or_else(|p| p.into_inner());
        for slot in views.entries.values() {
            slot.close();
        }
        views.entries.clear();
    }
}
impl RpcService for ScreenService {
    fn methods(&self) -> &'static [cate_protocol::MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        match rpc::Call::decode(request.method, request.params) {
            Err(error) => Reply::Error(error),
            Ok(rpc::Call::Next(request)) => match self.next(request).await {
                Ok(reply) => rpc::Next::reply(&reply).unwrap_or_else(|_| Failure::Internal.reply()),
                Err(error) => error.reply(),
            },
            Ok(rpc::Call::Close(request)) => {
                if request.view == 0 {
                    return Failure::Invalid.reply();
                }
                if self.bulk.is_none() {
                    return Failure::Unauthorized.reply();
                }
                if let Some(leaves) = request.leaves {
                    self.feeds
                        .trust
                        .holders()
                        .leave(leaves.terminal, (self.connection, leaves.viewer));
                }
                match self.close(request.view) {
                    Ok(closed) => {
                        rpc::Close::reply(&closed).unwrap_or_else(|_| Failure::Internal.reply())
                    }
                    Err(error) => error.reply(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn budget() -> Arc<Budget> {
        Arc::new(Budget {
            views: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
            scratch: Arc::new(Semaphore::new(1)),
        })
    }
    #[tokio::test(start_paused = true)]
    async fn a_next_frame_waits_for_its_time_but_what_was_typed_shows_at_once() {
        use crate::terminal_screen::ScreenRevision;
        let revision = |revision, inputs| ScreenRevision {
            revision,
            exhausted: false,
            inputs,
        };
        let (screen, mut changes) = watch::channel(revision(1, 0));
        let start = tokio::time::Instant::now();
        pace(None, false, &mut changes).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // Output alone does not hurry the next frame.
        screen.send_replace(revision(2, 0));
        pace(Some((start, 0)), false, &mut changes).await;
        assert!(start.elapsed() >= FRAME_INTERVAL);

        let sent = tokio::time::Instant::now();
        let echo = async {
            screen.send_replace(revision(3, 1));
        };
        tokio::join!(pace(Some((sent, 0)), false, &mut changes), echo);
        assert_eq!(sent.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_screen_nobody_sees_gets_a_frame_a_second_also_while_typed_at() {
        let (_screen, mut changes) = watch::channel(crate::terminal_screen::ScreenRevision {
            revision: 2,
            exhausted: false,
            inputs: 1,
        });
        let sent = tokio::time::Instant::now();
        pace(Some((sent, 0)), true, &mut changes).await;
        assert!(sent.elapsed() >= HIDDEN_INTERVAL);
    }
    #[test]
    fn retained_accounting_rejects_growth_transactionally_and_lives_until_actual_owner_drop() {
        let budget = budget();
        let monitor = ScreenFeedMonitor(budget.clone());
        let mut first = Charge {
            budget: budget.clone(),
            bytes: 0,
        };
        let mut second = Charge {
            budget: budget.clone(),
            bytes: 0,
        };
        first
            .resize(MAX_SCREEN_RETAINED_BYTES - 16)
            .unwrap_or_else(|_| panic!("initial charge"));
        second
            .resize(16)
            .unwrap_or_else(|_| panic!("second charge"));
        assert!(second.resize(17).is_err());
        assert_eq!(second.bytes, 16);
        assert_eq!(monitor.usage().retained_bytes, MAX_SCREEN_RETAINED_BYTES);
        drop(first);
        second
            .resize(64)
            .unwrap_or_else(|_| panic!("released charge"));
        assert_eq!(monitor.usage().retained_bytes, 64);
        drop(second);
        assert_eq!(monitor.usage().retained_bytes, 0);
    }
    #[test]
    fn slot_and_scratch_limits_are_immediate_and_release_only_with_their_leases() {
        let budget = budget();
        let monitor = ScreenFeedMonitor(budget.clone());
        let mut slots = Vec::new();
        for _ in 0..MAX_SCREEN_VIEWERS {
            slots.push(Count::new(budget.clone()).unwrap_or_else(|_| panic!("slot")));
        }
        assert!(Count::new(budget.clone()).is_err());
        assert_eq!(monitor.usage().viewers, MAX_SCREEN_VIEWERS);
        let scratch = budget.scratch.clone().try_acquire_owned().unwrap();
        assert_eq!(monitor.usage().scratch_jobs, 1);
        assert!(budget.scratch.clone().try_acquire_owned().is_err());
        drop(scratch);
        drop(slots);
        assert_eq!(
            monitor.usage(),
            ScreenFeedUsage {
                viewers: 0,
                retained_bytes: 0,
                scratch_jobs: 0
            }
        );
    }
}
