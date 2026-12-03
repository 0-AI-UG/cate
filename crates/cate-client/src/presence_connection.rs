use crate::{PresenceAttachment, PresenceProjection, PresenceProjectionError};
use cate_model::PanelId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    presence_rpc::{self as rpc, Attention, PresenceReport},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceView {
    pub viewed: BTreeSet<PanelId>,
    pub focused: Option<PanelId>,
    pub attention: Attention,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceConnectionState {
    Disconnected,
    Synchronizing,
    Live,
    Blocked,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceConnectionIssue {
    NotEnabled,
    InvalidView,
    IdExhausted,
    MalformedReply,
    Projection(PresenceProjectionError),
    Remote(RpcError),
}
impl fmt::Display for PresenceConnectionIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for PresenceConnectionIssue {}
pub struct PresenceOutbound {
    pub connection: PresenceAttachment,
    pub message: Message,
}
enum Pending {
    Poll,
    Update(u64),
}
/// Pure ephemeral RPC ownership. The adapter supplies transport, time and
/// attachment routing; updates are never stored in a recovery journal.
pub struct PresenceConnection {
    projection: PresenceProjection,
    attachment: Option<PresenceAttachment>,
    state: PresenceConnectionState,
    desired: Option<PresenceView>,
    dirty: bool,
    activity: bool,
    report: Option<PresenceReport>,
    publication_retry_after: Option<(u64, u64)>,
    next_rpc: u64,
    next_report: u64,
    pending: BTreeMap<u64, Pending>,
    cancellations: Vec<u64>,
}
impl Default for PresenceConnection {
    fn default() -> Self {
        Self {
            projection: PresenceProjection::default(),
            attachment: None,
            state: PresenceConnectionState::Disconnected,
            desired: None,
            dirty: false,
            activity: false,
            report: None,
            publication_retry_after: None,
            next_rpc: 0,
            next_report: 0,
            pending: BTreeMap::new(),
            cancellations: vec![],
        }
    }
}
impl PresenceConnection {
    pub fn state(&self) -> PresenceConnectionState {
        self.state
    }
    pub fn projection(&self) -> &PresenceProjection {
        &self.projection
    }
    pub fn attach(&mut self) -> Result<PresenceAttachment, PresenceConnectionIssue> {
        let attachment = self
            .projection
            .attach()
            .map_err(PresenceConnectionIssue::Projection)?;
        self.attachment = Some(attachment);
        self.state = PresenceConnectionState::Synchronizing;
        self.next_rpc = 0;
        self.next_report = 0;
        self.pending.clear();
        self.cancellations.clear();
        self.report = None;
        self.publication_retry_after = None;
        self.activity = false;
        self.dirty = self.desired.is_some();
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: PresenceAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        self.projection.disconnect(attachment);
        self.attachment = None;
        self.state = PresenceConnectionState::Disconnected;
        self.pending.clear();
        self.cancellations.clear();
        self.report = None;
        self.publication_retry_after = None;
        self.activity = false;
        self.dirty = self.desired.is_some();
    }
    pub fn publish(
        &mut self,
        view: PresenceView,
        active: bool,
    ) -> Result<(), PresenceConnectionIssue> {
        if view.viewed.len() > rpc::MAX_VIEWED_PANELS
            || view
                .focused
                .as_ref()
                .is_some_and(|id| !view.viewed.contains(id))
        {
            return Err(PresenceConnectionIssue::InvalidView);
        }
        if self.desired.as_ref() != Some(&view) {
            self.desired = Some(view);
            self.dirty = true;
        }
        if self.attachment.is_some()
            && self.state != PresenceConnectionState::Blocked
            && self.publication_retry_after.is_none()
            && active
        {
            self.activity = true;
            self.dirty = true;
        }
        Ok(())
    }
    fn block(&mut self, issue: PresenceConnectionIssue) -> PresenceConnectionIssue {
        self.cancellations.extend(self.pending.keys().copied());
        self.pending.clear();
        self.state = PresenceConnectionState::Blocked;
        if let Some(attachment) = self.attachment {
            self.projection.disconnect(attachment);
        }
        self.report = None;
        self.activity = false;
        issue
    }
    fn request<M: RpcMethod>(
        &mut self,
        params: &M::Params,
        pending: Pending,
    ) -> Result<Message, PresenceConnectionIssue> {
        let id = self
            .next_rpc
            .checked_add(1)
            .ok_or_else(|| self.block(PresenceConnectionIssue::IdExhausted))?;
        let message = M::request(id, params)
            .map_err(|_| self.block(PresenceConnectionIssue::MalformedReply))?;
        self.next_rpc = id;
        self.pending.insert(id, pending);
        Ok(message)
    }
    pub fn take_requests(&mut self) -> Result<Vec<PresenceOutbound>, PresenceConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(vec![]);
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if matches!(
            self.state,
            PresenceConnectionState::Synchronizing | PresenceConnectionState::Live
        ) {
            if !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Poll))
            {
                messages.push(self.request::<rpc::Poll>(
                    &rpc::PresencePollRequest {
                        after: self.projection.cursor().cloned(),
                    },
                    Pending::Poll,
                )?);
            }
            if self.state == PresenceConnectionState::Live
                && self.publication_retry_after.is_none()
                && !self
                    .pending
                    .values()
                    .any(|pending| matches!(pending, Pending::Update(_)))
            {
                if self.report.is_none() && self.dirty && self.desired.is_some() {
                    self.next_report = self
                        .next_report
                        .checked_add(1)
                        .ok_or_else(|| self.block(PresenceConnectionIssue::IdExhausted))?;
                    let view = self.desired.as_ref().expect("dirty view");
                    self.report = Some(PresenceReport {
                        report: self.next_report,
                        viewed: view.viewed.clone(),
                        focused: view.focused.clone(),
                        attention: view.attention,
                        active: self.activity,
                    });
                    self.dirty = false;
                    self.activity = false;
                }
                if let Some(report) = self.report.clone() {
                    messages.push(
                        self.request::<rpc::Update>(&report, Pending::Update(report.report))?,
                    );
                }
            }
        }
        Ok(messages
            .into_iter()
            .map(|message| PresenceOutbound {
                connection,
                message,
            })
            .collect())
    }
    pub fn request_expired(&mut self, attachment: PresenceAttachment, id: u64) {
        if self.attachment == Some(attachment) && self.pending.remove(&id).is_some() {
            self.cancellations.push(id);
        }
    }
    /// True indicates a newly installed snapshot; acknowledgement order does not
    /// replace the projection cursor. Obsolete attachment/reply IDs are ignored.
    pub fn receive(
        &mut self,
        attachment: PresenceAttachment,
        message: Message,
    ) -> Result<bool, PresenceConnectionIssue> {
        if self.attachment != Some(attachment) {
            return Ok(false);
        }
        let Message::Response { id, reply } = message else {
            return Err(self.block(PresenceConnectionIssue::MalformedReply));
        };
        let Some(pending) = self.pending.remove(&id) else {
            return if id > 0 && id <= self.next_rpc {
                Ok(false)
            } else {
                Err(self.block(PresenceConnectionIssue::MalformedReply))
            };
        };
        let value = match reply {
            Reply::Ok(value) => value,
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
                ) =>
            {
                return Ok(false);
            }
            Reply::Error(error)
                if error.code == RpcErrorCode::ResourceExhausted
                    && matches!(pending, Pending::Update(_)) =>
            {
                let Some(snapshot) = self.projection.snapshot() else {
                    return Err(self.block(PresenceConnectionIssue::MalformedReply));
                };
                self.publication_retry_after =
                    Some((snapshot.cursor.revision, snapshot.observed_at_ms));
                self.report = None;
                self.activity = false;
                self.dirty = self.desired.is_some();
                return Ok(false);
            }
            Reply::Error(error) => return Err(self.block(PresenceConnectionIssue::Remote(error))),
        };
        match pending {
            Pending::Poll => {
                let snapshot = rpc::Poll::decode_output(value)
                    .map_err(|_| self.block(PresenceConnectionIssue::MalformedReply))?;
                self.projection
                    .install(attachment, snapshot)
                    .map_err(|error| self.block(PresenceConnectionIssue::Projection(error)))?;
                if let Some((revision, observed_at_ms)) = self.publication_retry_after
                    && self.projection.snapshot().is_some_and(|snapshot| {
                        (snapshot.cursor.revision > revision
                            || snapshot.observed_at_ms > observed_at_ms)
                            && snapshot.entries.len() < rpc::MAX_CONNECTIONS
                    })
                {
                    self.publication_retry_after = None;
                }
                self.state = PresenceConnectionState::Live;
                Ok(true)
            }
            Pending::Update(report) => {
                let cursor = rpc::Update::decode_output(value)
                    .map_err(|_| self.block(PresenceConnectionIssue::MalformedReply))?;
                if self
                    .report
                    .as_ref()
                    .is_none_or(|pending| pending.report != report)
                    || cursor.revision == 0
                    || self
                        .projection
                        .cursor()
                        .is_none_or(|current| current.epoch != cursor.epoch)
                {
                    return Err(self.block(PresenceConnectionIssue::MalformedReply));
                }
                self.report = None;
                Ok(false)
            }
        }
    }
}
