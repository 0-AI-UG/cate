use crate::{ScreenAttachment, ScreenProjection};
use cate_model::EpochId;
use cate_protocol::{
    BulkHandle, Message, Reply, RpcError, RpcErrorCode, RpcMethod, screen_rpc as rpc,
    terminal_screen::{Cursor, Frame, MAX_PACKET_BYTES, Packet, Size, Snapshot},
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};
pub const MAX_CLIENT_SCREENS: usize = rpc::MAX_VIEWS;
/// Transfers under way at once: what the runtime holds for one connection.
const MAX_FETCHES: usize = 2;
const CAPACITY_RETRY_SLOTS: usize = 8;
const CAPACITY_RETRY_SPACING_MS: u64 = 20;

fn grid(size: Size) -> (u16, u16) {
    (size.cols, size.rows)
}

fn retry_delay(attempt: u8) -> Duration {
    Duration::from_millis(100u64 << (attempt.saturating_sub(1).min(6)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenConnectionId(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScreenViewId(u64);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenConnectionIssue {
    NotConnected,
    NotReady,
    Capacity,
    IdExhausted,
    MalformedReply,
    CorruptContent,
    DeadlineExceeded,
    Download,
    Remote(RpcError),
}
impl std::fmt::Display for ScreenConnectionIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ScreenConnectionIssue {}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenViewState {
    Loading,
    Live,
    Ended,
    Closing,
    Scrolling,
    Failed,
}
/// A view asking for its terminal to take its grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalFit {
    pub terminal: u64,
    pub viewer: u64,
    pub size: Size,
    /// The person uses the terminal here: take it from the screen that has it.
    pub take: bool,
}
pub struct ScreenOutbound {
    pub connection: ScreenConnectionId,
    pub message: Message,
}
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenBulkFetch {
    remote_view: u64,
    pub connection: ScreenConnectionId,
    pub view: ScreenViewId,
    pub cursor: Cursor,
    pub handle: BulkHandle,
    pub exit: Option<rpc::ScreenExit>,
    reset: Option<Size>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRetry {
    pub connection: ScreenConnectionId,
    pub view: ScreenViewId,
    pub delay: Duration,
    token: u64,
}
struct Retry {
    effect: ScreenRetry,
    taken: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closing {
    Viewport,
    User,
    Ended,
    Failed,
}
/// What an update says about its bytes.
struct Update {
    cursor: Cursor,
    exit: Option<rpc::ScreenExit>,
    reset: Option<Size>,
}
/// The next bytes of a VT view. A `reset` means: clear the screen, take this
/// grid, then these bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtOutput {
    pub reset: Option<Size>,
    pub bytes: Vec<u8>,
}
/// A view that is a terminal of its own.
#[derive(Default)]
struct Vt {
    scrollback: u16,
    cursor: Option<Cursor>,
    size: Option<Size>,
    output: Option<VtOutput>,
    /// The output was handed out and the view has not drawn it yet.
    drawing: bool,
}
struct View {
    vt: Option<Vt>,
    remote: u64,
    /// What the open feed was asked for.
    history_offset: u16,
    measured_at: Option<u64>,
    /// Where the view is, or should go once the feed reopens.
    desired_offset: u16,
    desired_measured_at: Option<u64>,
    terminal: u64,
    epoch: EpochId,
    projection: ScreenProjection,
    projection_id: ScreenAttachment,
    offer: Option<(ScreenBulkFetch, bool)>,
    pending: Option<u64>,
    retry: Option<Retry>,
    closing: Option<Closing>,
    remote_closed: bool,
    hidden: bool,
    /// The grid this view would show as its own.
    wanted: Option<Size>,
    /// Who holds the terminal's size, as the engine last told this view.
    holding: rpc::Holding,
    /// Something changed that may ask for a fit.
    settle: bool,
    exit: Option<rpc::ScreenExit>,
    issue: Option<ScreenConnectionIssue>,
    busy: u8,
    timeouts: u8,
    downloads: u8,
    closes: u8,
}
impl View {
    fn size(&self) -> Option<Size> {
        match &self.vt {
            Some(vt) => vt.size,
            None => self.projection.frame().map(|frame| frame.size),
        }
    }
    fn cursor(&self) -> Option<&Cursor> {
        match &self.vt {
            Some(vt) => vt.cursor.as_ref(),
            None => self.projection.cursor(),
        }
    }
}
#[derive(Clone, Copy)]
enum Pending {
    Next(ScreenViewId),
    Close(ScreenViewId),
}
#[derive(Default)]
pub struct ScreenConnection {
    generation: u64,
    attachment: Option<ScreenConnectionId>,
    next_view: u64,
    next_remote: u64,
    next_rpc: u64,
    next_retry: u64,
    next_capacity_retry_slot: usize,
    views: BTreeMap<ScreenViewId, View>,
    pending: BTreeMap<u64, Pending>,
    cancellations: Vec<u64>,
    last_fetch: u64,
    fetches: Vec<ScreenBulkFetch>,
}
impl ScreenConnection {
    pub fn attach(&mut self) -> Result<ScreenConnectionId, ScreenConnectionIssue> {
        if let Some(old) = self.attachment {
            self.connection_lost(old);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        let id = ScreenConnectionId(self.generation);
        self.attachment = Some(id);
        self.next_rpc = 0;
        self.next_capacity_retry_slot = 0;
        Ok(id)
    }
    pub fn connection_lost(&mut self, id: ScreenConnectionId) {
        if self.attachment == Some(id) {
            self.attachment = None;
            self.views.clear();
            self.pending.clear();
            self.cancellations.clear();
            self.fetches.clear();
        }
    }
    pub fn open(
        &mut self,
        epoch: EpochId,
        terminal: u64,
    ) -> Result<ScreenViewId, ScreenConnectionIssue> {
        self.open_at(epoch, terminal, 0)
    }
    /// A view that is a terminal of its own and reads the program's VT
    /// output, its first chunk the screen with `scrollback` lines above it.
    pub fn open_vt(
        &mut self,
        epoch: EpochId,
        terminal: u64,
        scrollback: u16,
    ) -> Result<ScreenViewId, ScreenConnectionIssue> {
        let id = self.open_at(epoch, terminal, 0)?;
        if let Some(view) = self.views.get_mut(&id) {
            view.vt = Some(Vt {
                scrollback,
                ..Vt::default()
            });
        }
        Ok(id)
    }
    /// The bytes a VT view has to draw. No more are asked for until
    /// [`ScreenConnection::drawn`], so a slow view is not flooded.
    pub fn take_output(&mut self, id: ScreenViewId) -> Option<VtOutput> {
        let vt = self.views.get_mut(&id)?.vt.as_mut()?;
        let output = vt.output.take()?;
        vt.drawing = true;
        Some(output)
    }
    pub fn drawn(&mut self, id: ScreenViewId) {
        if let Some(vt) = self.views.get_mut(&id).and_then(|view| view.vt.as_mut()) {
            vt.drawing = false;
        }
    }
    /// The grid of the PTY as this view was last told it.
    pub fn size(&self, id: ScreenViewId) -> Option<Size> {
        self.views.get(&id)?.size()
    }
    pub fn open_at(
        &mut self,
        epoch: EpochId,
        terminal: u64,
        history_offset: u16,
    ) -> Result<ScreenViewId, ScreenConnectionIssue> {
        if history_offset > cate_protocol::terminal_screen::MAX_HISTORY_OFFSET {
            return Err(ScreenConnectionIssue::NotReady);
        }
        self.attachment.ok_or(ScreenConnectionIssue::NotConnected)?;
        if terminal == 0 {
            return Err(ScreenConnectionIssue::NotReady);
        }
        if self.views.len() >= MAX_CLIENT_SCREENS {
            return Err(ScreenConnectionIssue::Capacity);
        }
        let number = self
            .next_view
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        let remote = self
            .next_remote
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        let mut projection = ScreenProjection::default();
        let projection_id = projection
            .attach(epoch.clone(), terminal)
            .map_err(|_| ScreenConnectionIssue::IdExhausted)?;
        self.next_view = number;
        self.next_remote = remote;
        let id = ScreenViewId(number);
        self.views.insert(
            id,
            View {
                vt: None,
                remote,
                history_offset,
                measured_at: None,
                desired_offset: history_offset,
                desired_measured_at: None,
                terminal,
                epoch,
                projection,
                projection_id,
                offer: None,
                pending: None,
                retry: None,
                closing: None,
                remote_closed: false,
                hidden: false,
                wanted: None,
                holding: rpc::Holding::default(),
                settle: false,
                exit: None,
                issue: None,
                busy: 0,
                timeouts: 0,
                downloads: 0,
                closes: 0,
            },
        );
        Ok(id)
    }
    pub fn frame(&self, id: ScreenViewId) -> Option<&Frame> {
        self.views.get(&id)?.projection.frame()
    }
    pub fn shared_frame(&self, id: ScreenViewId) -> Option<std::sync::Arc<Frame>> {
        self.views.get(&id)?.projection.shared_frame()
    }
    pub fn requested_history_offset(&self, id: ScreenViewId) -> Option<u16> {
        Some(self.views.get(&id)?.desired_offset)
    }
    pub fn exit(&self, id: ScreenViewId) -> Option<rpc::ScreenExit> {
        self.views.get(&id)?.exit
    }
    pub fn issue(&self, id: ScreenViewId) -> Option<&ScreenConnectionIssue> {
        self.views.get(&id)?.issue.as_ref()
    }
    pub fn state(&self, id: ScreenViewId) -> Option<ScreenViewState> {
        let v = self.views.get(&id)?;
        Some(if v.issue.is_some() {
            ScreenViewState::Failed
        } else if v.closing == Some(Closing::Viewport) {
            ScreenViewState::Scrolling
        } else if v.exit.is_some() {
            ScreenViewState::Ended
        } else if v.closing.is_some() {
            ScreenViewState::Closing
        } else if v.size().is_some() {
            ScreenViewState::Live
        } else {
            ScreenViewState::Loading
        })
    }
    /// Retire the old remote feed before reopening at the latest desired offset.
    pub fn set_history_offset(
        &mut self,
        id: ScreenViewId,
        offset: u16,
    ) -> Result<bool, ScreenConnectionIssue> {
        self.attachment.ok_or(ScreenConnectionIssue::NotConnected)?;
        if offset > cate_protocol::terminal_screen::MAX_HISTORY_OFFSET {
            return Err(ScreenConnectionIssue::NotReady);
        }
        let view = self
            .views
            .get_mut(&id)
            .ok_or(ScreenConnectionIssue::NotReady)?;
        if view.issue.is_some() || view.closing == Some(Closing::User) {
            return Err(ScreenConnectionIssue::NotReady);
        }
        if view.desired_offset == offset {
            return Ok(false);
        }
        self.next_remote
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        view.desired_offset = offset;
        // Output may arrive before the feed reopens. Without a frame yet,
        // the offset still counts from the one the last request named.
        view.desired_measured_at = view
            .projection
            .frame()
            .map(|frame| frame.metadata.scrolled_lines)
            .or(view.desired_measured_at);
        if view.closing == Some(Closing::Viewport) {
            return Ok(true);
        }
        if view.remote_closed {
            self.reopen(id)?;
            return Ok(true);
        }
        let closing = view.closing.is_some();
        if !closing {
            self.retire_pending(id);
        }
        let view = self.views.get_mut(&id).expect("scroll view");
        view.closing = Some(Closing::Viewport);
        view.offer = None;
        view.retry = None;
        Ok(true)
    }
    fn reopen(&mut self, id: ScreenViewId) -> Result<(), ScreenConnectionIssue> {
        let remote = self
            .next_remote
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        let view = self.views.get_mut(&id).expect("retired viewport");
        view.projection_id = view
            .projection
            .attach(view.epoch.clone(), view.terminal)
            .map_err(|_| ScreenConnectionIssue::IdExhausted)?;
        view.remote = remote;
        view.history_offset = view.desired_offset;
        view.measured_at = view.desired_measured_at.filter(|_| view.desired_offset > 0);
        view.offer = None;
        view.pending = None;
        view.retry = None;
        view.closing = None;
        view.remote_closed = false;
        view.exit = None;
        view.issue = None;
        view.busy = 0;
        view.timeouts = 0;
        view.downloads = 0;
        view.closes = 0;
        self.next_remote = remote;
        Ok(())
    }
    fn retire_pending(&mut self, id: ScreenViewId) {
        if let Some(view) = self.views.get_mut(&id)
            && let Some(rpc) = view.pending.take()
        {
            self.pending.remove(&rpc);
            self.cancellations.push(rpc);
        }
    }
    /// Report whether the viewer shows this view. A view that becomes
    /// visible asks again at once instead of waiting for the outstanding poll.
    pub fn set_visible(&mut self, id: ScreenViewId, visible: bool) -> bool {
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        if view.hidden != visible {
            return true;
        }
        view.hidden = !visible;
        view.settle |= visible;
        // The engine learns at once who is looking.
        if view.closing.is_none() {
            self.retire_pending(id);
        }
        true
    }
    /// The grid this view would show as its own. The PTY takes it while no
    /// other viewer on screen holds it; none asks for nothing.
    pub fn want(&mut self, id: ScreenViewId, size: Option<Size>) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.wanted.map(grid) != size.map(grid) {
            view.settle = true;
        }
        view.wanted = size;
    }
    /// The person uses the terminal in this view: the PTY takes its grid.
    pub fn take(&self, id: ScreenViewId) -> Option<TerminalFit> {
        let view = self.views.get(&id)?;
        Some(TerminalFit {
            terminal: view.terminal,
            viewer: id.0,
            size: view.wanted?,
            take: true,
        })
    }
    /// What views ask of their terminals since the last call: a free PTY
    /// takes the grid of a view on screen. A view of a terminal that cannot
    /// be `commanded` yet asks later.
    pub fn take_fits(&mut self, commanded: impl Fn(u64) -> bool) -> Vec<TerminalFit> {
        let mut fits = Vec::new();
        for (id, view) in &mut self.views {
            if view.closing.is_some() || !view.settle || !commanded(view.terminal) {
                continue;
            }
            let Some(size) = view.size() else {
                continue;
            };
            let holding = &view.holding;
            view.settle = false;
            let Some(wanted) = view.wanted else {
                continue;
            };
            if view.hidden
                || holding.holder.is_some()
                || (holding.mine && grid(wanted) == grid(size))
                || view.exit.is_some()
            {
                continue;
            }
            fits.push(TerminalFit {
                terminal: view.terminal,
                viewer: id.0,
                size: wanted,
                take: false,
            });
        }
        fits
    }
    /// Whether the PTY has the grid this view wants, or another viewer keeps
    /// it from that: its screen stays laid out as it is.
    pub fn laid_out(&self, id: ScreenViewId) -> bool {
        self.views.get(&id).is_some_and(|view| {
            view.size().is_some_and(|size| {
                view.holding.holder.is_some()
                    || view.wanted.is_some_and(|wanted| grid(wanted) == grid(size))
            })
        })
    }
    /// The device whose viewer keeps the PTY at a size this view cannot show
    /// as its own.
    pub fn held_by(&self, id: ScreenViewId) -> Option<&rpc::Holder> {
        let view = self.views.get(&id)?;
        let size = view.size()?;
        if view.wanted.is_none_or(|wanted| grid(wanted) == grid(size)) {
            return None;
        }
        view.holding.holder.as_ref()
    }
    pub fn close(&mut self, id: ScreenViewId) -> bool {
        let Some(view) = self.views.get(&id) else {
            return false;
        };
        if view.remote_closed {
            self.views.remove(&id);
            return true;
        }
        if let Some(closing) = view.closing {
            // A feed closing to reopen elsewhere says nothing of leaving.
            if closing == Closing::Viewport {
                self.retire_pending(id);
            }
            self.views.get_mut(&id).expect("known view").closing = Some(Closing::User);
            return true;
        }
        self.retire_pending(id);
        let view = self.views.get_mut(&id).expect("known view");
        view.closing = Some(Closing::User);
        view.offer = None;
        view.retry = None;
        true
    }
    fn fail(&mut self, id: ScreenViewId, issue: ScreenConnectionIssue) {
        self.retire_pending(id);
        if let Some(view) = self.views.get_mut(&id) {
            view.issue = Some(issue);
            view.offer = None;
            view.retry = None;
            view.closing = Some(Closing::Failed);
        }
    }
    fn retry(&mut self, id: ScreenViewId, delay: Duration) -> Result<(), ScreenConnectionIssue> {
        self.next_retry = self
            .next_retry
            .checked_add(1)
            .ok_or(ScreenConnectionIssue::IdExhausted)?;
        let connection = self.attachment.ok_or(ScreenConnectionIssue::NotConnected)?;
        let view = self.views.get_mut(&id).expect("retry view");
        view.retry = Some(Retry {
            effect: ScreenRetry {
                connection,
                view: id,
                delay,
                token: self.next_retry,
            },
            taken: false,
        });
        Ok(())
    }

    fn capacity_retry_delay(&mut self, attempt: u8) -> Duration {
        let delay = retry_delay(attempt);
        let multiple_active_views = self
            .views
            .values()
            .filter(|view| view.closing.is_none() && !view.remote_closed)
            .nth(1)
            .is_some();
        if !multiple_active_views {
            return delay;
        }
        // Captures fail quickly when simultaneous screen polls contend for
        // scratch or bulk capacity. Spread retries without serializing the
        // independent long polls that may go idle.
        let slot = self.next_capacity_retry_slot;
        self.next_capacity_retry_slot = (slot + 1) % CAPACITY_RETRY_SLOTS;
        delay + Duration::from_millis(slot as u64 * CAPACITY_RETRY_SPACING_MS)
    }
    pub fn take_retries(&mut self) -> Vec<ScreenRetry> {
        self.views
            .values_mut()
            .filter_map(|v| {
                let r = v.retry.as_mut()?;
                if r.taken {
                    None
                } else {
                    r.taken = true;
                    Some(r.effect)
                }
            })
            .collect()
    }
    pub fn is_retry_current(&self, retry: ScreenRetry) -> bool {
        self.attachment == Some(retry.connection)
            && self
                .views
                .get(&retry.view)
                .and_then(|v| v.retry.as_ref())
                .is_some_and(|r| r.effect == retry)
    }
    pub fn retry_ready(&mut self, retry: ScreenRetry) {
        if self.is_retry_current(retry) {
            self.views.get_mut(&retry.view).expect("retry view").retry = None;
        }
    }
    pub fn take_requests(&mut self) -> Result<Vec<ScreenOutbound>, ScreenConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(Vec::new());
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        let mut ids: Vec<_> = self.views.keys().copied().collect();
        ids.sort_by_key(|id| self.views[id].remote);
        for id in ids {
            let view = self.views.get_mut(&id).expect("view");
            if view.pending.is_some() || view.remote_closed || view.retry.is_some() {
                continue;
            }
            // A view still drawing takes no more.
            if view.closing.is_none()
                && view
                    .vt
                    .as_ref()
                    .is_some_and(|vt| vt.drawing || vt.output.is_some())
            {
                continue;
            }
            let rpc = self
                .next_rpc
                .checked_add(1)
                .ok_or(ScreenConnectionIssue::IdExhausted)?;
            let (message, kind) = if view.closing.is_some() {
                view.closes += 1;
                (
                    rpc::Close::request(
                        rpc,
                        &rpc::ScreenClose {
                            view: view.remote,
                            leaves: (view.closing != Some(Closing::Viewport)).then_some(
                                rpc::ScreenLeaves {
                                    terminal: view.terminal,
                                    viewer: id.0,
                                },
                            ),
                        },
                    ),
                    Pending::Close(id),
                )
            } else if view.offer.is_none() {
                (
                    rpc::Next::request(
                        rpc,
                        &rpc::ScreenNext {
                            history_offset: view.history_offset,
                            measured_at: view.measured_at,
                            view: view.remote,
                            terminal: view.terminal,
                            after: view.cursor().cloned(),
                            vt: view.vt.as_ref().map(|vt| vt.scrollback),
                            hidden: view.hidden,
                            viewer: id.0,
                            told: view.holding.clone(),
                        },
                    ),
                    Pending::Next(id),
                )
            } else {
                continue;
            };
            messages.push(message.map_err(|_| ScreenConnectionIssue::MalformedReply)?);
            self.next_rpc = rpc;
            view.pending = Some(rpc);
            self.pending.insert(rpc, kind);
        }
        Ok(messages
            .into_iter()
            .map(|message| ScreenOutbound {
                connection,
                message,
            })
            .collect())
    }
    pub fn receive(
        &mut self,
        connection: ScreenConnectionId,
        message: Message,
    ) -> Result<(), ScreenConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(ScreenConnectionIssue::MalformedReply);
        };
        let Some(pending) = self.pending.remove(&id) else {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(ScreenConnectionIssue::MalformedReply)
            };
        };
        let view_id = match pending {
            Pending::Next(id) | Pending::Close(id) => id,
        };
        let Some(view) = self.views.get_mut(&view_id) else {
            return Ok(());
        };
        view.pending = None;
        match reply {
            Reply::Error(error) => {
                if matches!(pending, Pending::Close(_)) {
                    if error.code == RpcErrorCode::Gone {
                        return self.closed(view_id);
                    }
                    if view.closes >= 3 {
                        return Err(ScreenConnectionIssue::DeadlineExceeded);
                    }
                    let attempts = view.closes;
                    return self.retry(view_id, retry_delay(attempts));
                }
                if error.code == RpcErrorCode::ResourceExhausted {
                    view.busy += 1;
                    if view.busy < 8 {
                        let attempts = view.busy;
                        let delay = self.capacity_retry_delay(attempts);
                        return self.retry(view_id, delay);
                    }
                }
                self.fail(view_id, ScreenConnectionIssue::Remote(error));
                Ok(())
            }
            Reply::Ok(value) => match pending {
                Pending::Close(_) => {
                    rpc::Close::decode_output(value)
                        .map_err(|_| ScreenConnectionIssue::MalformedReply)?;
                    self.closed(view_id)
                }
                Pending::Next(_) => {
                    let reply = rpc::Next::decode_output(value)
                        .map_err(|_| ScreenConnectionIssue::MalformedReply)?;
                    let (number, cursor) = match &reply {
                        rpc::ScreenReply::Idle { view, cursor }
                        | rpc::ScreenReply::Update { view, cursor, .. }
                        | rpc::ScreenReply::Held { view, cursor, .. } => (*view, cursor),
                    };
                    if number != view.remote
                        || (view.history_offset == 0 && cursor.viewport != 0)
                        || cursor.epoch != view.epoch
                        || cursor.terminal != view.terminal
                    {
                        return Err(ScreenConnectionIssue::MalformedReply);
                    }
                    view.busy = 0;
                    view.timeouts = 0;
                    match reply {
                        rpc::ScreenReply::Idle { cursor, .. } => {
                            if view.cursor() != Some(&cursor) {
                                return Err(ScreenConnectionIssue::MalformedReply);
                            }
                            Ok(())
                        }
                        rpc::ScreenReply::Held {
                            cursor, holding, ..
                        } => {
                            if view.cursor() != Some(&cursor) {
                                return Err(ScreenConnectionIssue::MalformedReply);
                            }
                            view.holding = holding;
                            view.settle = true;
                            Ok(())
                        }
                        rpc::ScreenReply::Update {
                            cursor,
                            frame,
                            exit,
                            reset,
                            ..
                        } => {
                            let sized = match &frame {
                                rpc::ScreenContent::Inline(bytes) => {
                                    (1..=rpc::MAX_INLINE_BYTES).contains(&bytes.len())
                                }
                                rpc::ScreenContent::Bulk(handle) => {
                                    (1..=MAX_PACKET_BYTES as u64)
                                        .contains(&handle.descriptor.length)
                                        && handle.descriptor.id != 0
                                }
                            };
                            if !sized
                                || exit.is_some_and(|e| !e.valid())
                                || view
                                    .cursor()
                                    .is_some_and(|old| cursor.revision <= old.revision)
                                || reset
                                    .is_some_and(|size| view.vt.is_none() || size.cells().is_none())
                                || (view.vt.is_some() && view.cursor().is_none() && reset.is_none())
                            {
                                return Err(ScreenConnectionIssue::MalformedReply);
                            }
                            match frame {
                                // A view on its way out takes no more.
                                rpc::ScreenContent::Inline(bytes) => {
                                    if view.closing.is_none() {
                                        let update = Update {
                                            cursor,
                                            exit,
                                            reset,
                                        };
                                        self.install(view_id, update, bytes)?;
                                    }
                                }
                                rpc::ScreenContent::Bulk(handle) => {
                                    view.offer = Some((
                                        ScreenBulkFetch {
                                            remote_view: view.remote,
                                            connection,
                                            view: view_id,
                                            cursor,
                                            handle,
                                            exit,
                                            reset,
                                        },
                                        false,
                                    ));
                                }
                            }
                            Ok(())
                        }
                    }
                }
            },
        }
    }
    fn closed(&mut self, id: ScreenViewId) -> Result<(), ScreenConnectionIssue> {
        if self.views.get(&id).expect("closed view").closing == Some(Closing::Viewport) {
            return self.reopen(id);
        }
        let view = self.views.get_mut(&id).expect("closed view");
        if view.closing == Some(Closing::User) {
            self.views.remove(&id);
        } else {
            view.remote_closed = true;
            view.retry = None;
        }
        Ok(())
    }
    pub fn request_expired(
        &mut self,
        connection: ScreenConnectionId,
        id: u64,
    ) -> Result<(), ScreenConnectionIssue> {
        if self.attachment != Some(connection) {
            return Ok(());
        }
        let Some(pending) = self.pending.remove(&id) else {
            return Ok(());
        };
        self.cancellations.push(id);
        let view_id = match pending {
            Pending::Next(v) | Pending::Close(v) => v,
        };
        let view = self.views.get_mut(&view_id).expect("pending view");
        view.pending = None;
        if matches!(pending, Pending::Close(_)) {
            if view.closes >= 3 {
                return Err(ScreenConnectionIssue::DeadlineExceeded);
            }
            let attempts = view.closes;
            self.retry(view_id, retry_delay(attempts))
        } else {
            view.timeouts += 1;
            if view.timeouts >= 3 {
                self.fail(view_id, ScreenConnectionIssue::DeadlineExceeded);
                Ok(())
            } else {
                let attempts = view.timeouts;
                self.retry(view_id, retry_delay(attempts))
            }
        }
    }
    /// The next transfer to start. A few views fetch at once, in turn.
    pub fn take_bulk_fetch(&mut self) -> Option<ScreenBulkFetch> {
        let mut fetches = std::mem::take(&mut self.fetches);
        fetches.retain(|fetch| self.is_bulk_fetch_current(fetch));
        self.fetches = fetches;
        if self.fetches.len() >= MAX_FETCHES {
            return None;
        }
        let ready: Vec<_> = self
            .views
            .iter()
            .filter_map(|(id, v)| {
                (v.closing.is_none()
                    && v.retry.is_none()
                    && v.offer.as_ref().is_some_and(|(_, taken)| !*taken))
                .then_some(*id)
            })
            .collect();
        let id = ready
            .iter()
            .copied()
            .find(|id| id.0 > self.last_fetch)
            .or_else(|| ready.first().copied())?;
        let (fetch, taken) = self.views.get_mut(&id)?.offer.as_mut()?;
        *taken = true;
        self.last_fetch = id.0;
        let fetch = fetch.clone();
        self.fetches.push(fetch.clone());
        Some(fetch)
    }
    pub fn is_bulk_fetch_current(&self, fetch: &ScreenBulkFetch) -> bool {
        self.attachment == Some(fetch.connection)
            && self.views.get(&fetch.view).is_some_and(|v| {
                v.closing.is_none()
                    && v.offer
                        .as_ref()
                        .is_some_and(|(current, _)| current == fetch)
            })
    }
    pub fn complete_bulk_fetch(
        &mut self,
        fetch: &ScreenBulkFetch,
        bytes: Vec<u8>,
    ) -> Result<bool, ScreenConnectionIssue> {
        if !self.is_bulk_fetch_current(fetch) {
            return Ok(false);
        }
        self.fetches.retain(|under_way| under_way != fetch);
        if bytes.len() as u64 != fetch.handle.descriptor.length
            || <[u8; 32]>::from(Sha256::digest(&bytes)) != fetch.handle.descriptor.sha256
        {
            return Err(ScreenConnectionIssue::CorruptContent);
        }
        let update = Update {
            cursor: fetch.cursor.clone(),
            exit: fetch.exit,
            reset: fetch.reset,
        };
        self.install(fetch.view, update, bytes)?;
        Ok(true)
    }
    fn install(
        &mut self,
        id: ScreenViewId,
        update: Update,
        bytes: Vec<u8>,
    ) -> Result<(), ScreenConnectionIssue> {
        let view = self.views.get_mut(&id).expect("updated view");
        if let Some(vt) = &mut view.vt {
            let before = vt.size.map(grid);
            vt.cursor = Some(update.cursor.clone());
            vt.size = update.reset.or(vt.size);
            vt.output = Some(VtOutput {
                reset: update.reset,
                bytes,
            });
            view.settle |= before != vt.size.map(grid);
            view.offer = None;
            view.downloads = 0;
            view.exit = update.exit;
            if view.exit.is_some() {
                view.closing = Some(Closing::Ended);
            }
            return Ok(());
        }
        let packet =
            Packet::decode_binary(&bytes).map_err(|_| ScreenConnectionIssue::MalformedReply)?;
        let cursor = match &packet {
            Packet::Snapshot(s) => &s.cursor,
            Packet::Delta(d) => &d.to,
        };
        if cursor != &update.cursor {
            return Err(ScreenConnectionIssue::MalformedReply);
        }
        let before = view.projection.frame().map(|frame| grid(frame.size));
        // The first frame shows the lines the offset named, or the oldest
        // ones left. Later frames keep them, also across a resize.
        if let Packet::Snapshot(Snapshot { metadata, .. }) = &packet
            && view.projection.frame().is_none()
        {
            let moved = view
                .measured_at
                .map_or(0, |then| metadata.scrolled_lines.saturating_sub(then));
            let expected = u64::from(view.history_offset).saturating_add(moved);
            if u64::from(cursor.viewport) != expected.min(u64::from(metadata.history_lines)) {
                return Err(ScreenConnectionIssue::MalformedReply);
            }
        }
        view.projection
            .install(view.projection_id, packet)
            .map_err(|_| ScreenConnectionIssue::MalformedReply)?;
        view.desired_offset = update.cursor.viewport;
        view.offer = None;
        view.downloads = 0;
        view.exit = update.exit;
        if view.exit.is_some() {
            view.closing = Some(Closing::Ended);
        }
        view.settle |= before != view.projection.frame().map(|frame| grid(frame.size));
        Ok(())
    }
    pub fn fail_bulk_fetch(
        &mut self,
        fetch: &ScreenBulkFetch,
    ) -> Result<(), ScreenConnectionIssue> {
        if !self.is_bulk_fetch_current(fetch) {
            return Ok(());
        }
        self.fetches.retain(|under_way| under_way != fetch);
        let view = self.views.get_mut(&fetch.view).expect("fetch view");
        view.downloads += 1;
        if view.downloads >= 3 {
            self.fail(fetch.view, ScreenConnectionIssue::Download);
            Ok(())
        } else {
            view.offer.as_mut().expect("offer").1 = false;
            let attempts = view.downloads;
            self.retry(fetch.view, retry_delay(attempts))
        }
    }
}
